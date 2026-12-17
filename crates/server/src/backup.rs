//! Backups of the whole Postgres server (PoPosta's database and Stalwart's,
//! which holds the mail when Stalwart keeps its data in Postgres) to an
//! S3-compatible server, daily at a set time and on demand. Three modes:
//!
//! - incremental: a gzipped SQL file of every database without the contents
//!   of Stalwart's mail files (its table `t`: content-addressed blobs that
//!   never change), plus each mail file uploaded once to
//!   `mail-files/<database>/<hash>` and a list of the mail files the backup
//!   needs (`poposta-<time>.mail-files.gz`). Old backups beyond `keep_last`
//!   are deleted, and mail files no kept backup lists.
//! - copies: a full `pg_dumpall` every time, the newest `keep_last` kept.
//! - single: one full copy, `poposta-latest.sql.gz`, overwritten each time;
//!   PoPosta deletes nothing (versions are the S3 server's job).
//!
//! `poposta-server restore-mail-files [backup]` puts the mail files back
//! after the SQL file of an incremental backup was loaded.

use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError};
use crate::AppState;
use axum::extract::State;
use axum::Json;
use chrono::{DateTime, Duration, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use hmac::{Hmac, Mac};
use futures::StreamExt;
use poposta_api_types::{backup_mode, ActionResult, BackupDatabase, BackupOverview, BackupRun, BackupSettings, BackupSettingsUpdate};
use sha2::{Digest, Sha256};
use sqlx::Connection;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use uuid::Uuid;

static RUNNING: AtomicBool = AtomicBool::new(false);
const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const FILE_PREFIX: &str = "poposta-";
const FILE_SUFFIX: &str = ".sql.gz";
const LIST_SUFFIX: &str = ".mail-files.gz";
const SINGLE_NAME: &str = "poposta-latest.sql.gz";
const MAIL_DIR: &str = "mail-files/";
/// Mail files uploaded or restored at the same time.
const PARALLEL: usize = 8;

/// Stored settings, secret included.
#[derive(Clone, Debug, sqlx::FromRow)]
struct Settings {
    enabled: bool,
    endpoint: String,
    region: String,
    bucket: String,
    prefix: String,
    access_key: String,
    secret_key: String,
    path_style: bool,
    time_minute: i32,
    timezone: String,
    keep_last: i32,
    mode: String,
}

async fn settings(db: &sqlx::PgPool) -> ApiResult<Option<Settings>> {
    Ok(sqlx::query_as(
        "SELECT enabled, endpoint, region, bucket, prefix, access_key, secret_key, path_style, time_minute, timezone, keep_last, mode
         FROM backup_settings",
    )
    .fetch_optional(db)
    .await?)
}

fn require_admin(user: &CurrentUser) -> ApiResult<()> {
    if user.is_admin && !user.is_bot {
        Ok(())
    } else {
        Err(AppError::Forbidden("Only PoPosta admins can manage backups".into()))
    }
}

fn hhmm(m: i32) -> String {
    format!("{:02}:{:02}", m / 60, m % 60)
}

/// The next daily run after `after`.
fn next_run(set: &Settings, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let tz: Tz = set.timezone.parse().ok()?;
    let local = after.with_timezone(&tz);
    let time = NaiveTime::from_hms_opt((set.time_minute / 60) as u32, (set.time_minute % 60) as u32, 0)?;
    for add in 0..3 {
        let day = local.date_naive() + Duration::days(add);
        if let Some(t) = tz.from_local_datetime(&day.and_time(time)).earliest() {
            let t = t.with_timezone(&Utc);
            if t > after {
                return Some(t);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// S3 (Signature Version 4)
// ---------------------------------------------------------------------------

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let _ = e.write_all(data);
    e.finish().unwrap_or_default()
}

fn gunzip(data: &[u8]) -> Result<String, String> {
    let mut out = String::new();
    flate2::read::GzDecoder::new(data).read_to_string(&mut out).map_err(|e| format!("unpacking: {e}"))?;
    Ok(out)
}

fn human(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 30 => format!("{:.1} GB", b as f64 / (1u64 << 30) as f64),
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1u64 << 20) as f64),
        b if b >= 1 << 10 => format!("{} KB", b >> 10),
        b => format!("{b} bytes"),
    }
}

fn hmac(key: &[u8], data: &str) -> Vec<u8> {
    let mut m = Hmac::<Sha256>::new_from_slice(key).expect("any key length");
    m.update(data.as_bytes());
    m.finalize().into_bytes().to_vec()
}

/// URI-encodes as S3 wants it; `/` kept in paths.
fn s3_encode(s: &str, keep_slash: bool) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b'/' if keep_slash => out.push('/'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

struct S3 {
    set: Settings,
    http: reqwest::Client,
}

impl S3 {
    fn new(set: Settings) -> Result<Self, String> {
        // An unreachable server (wrong address, firewall, VPN-only host)
        // should fail in seconds, not after the long upload timeouts.
        let http = crate::extraca::client()
            .connect_timeout(std::time::Duration::from_secs(10))
            .build()
            .map_err(|e| format!("HTTP client: {}", crate::ops::error_chain(&e)))?;
        Ok(S3 { set, http })
    }

    /// URL for an object key ("" for the bucket itself).
    fn url(&self, key: &str) -> Result<url::Url, String> {
        let base = url::Url::parse(self.set.endpoint.trim_end_matches('/')).map_err(|e| format!("endpoint: {e}"))?;
        let host = base.host_str().ok_or("endpoint has no host name")?;
        let mut u = base.clone();
        if self.set.path_style {
            u.set_path(&format!("/{}/{}", s3_encode(&self.set.bucket, false), s3_encode(key, true)));
        } else {
            u.set_host(Some(&format!("{}.{host}", self.set.bucket))).map_err(|e| e.to_string())?;
            u.set_path(&format!("/{}", s3_encode(key, true)));
        }
        Ok(u)
    }

    /// A signed request. `query` is already sorted and encoded.
    fn request(&self, method: reqwest::Method, key: &str, query: &str, payload_hash: &str) -> Result<reqwest::RequestBuilder, String> {
        let mut u = self.url(key)?;
        u.set_query(if query.is_empty() { None } else { Some(query) });
        let host = match u.port() {
            Some(p) => format!("{}:{p}", u.host_str().unwrap_or_default()),
            None => u.host_str().unwrap_or_default().to_string(),
        };
        let now = Utc::now();
        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let date = now.format("%Y%m%d").to_string();
        let region = if self.set.region.trim().is_empty() { "us-east-1" } else { self.set.region.trim() };
        let canonical = format!(
            "{method}\n{}\n{query}\nhost:{host}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\n\nhost;x-amz-content-sha256;x-amz-date\n{payload_hash}",
            u.path()
        );
        let scope = format!("{date}/{region}/s3/aws4_request");
        let to_sign = format!("AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}", hex(&Sha256::digest(canonical.as_bytes())));
        let mut key_bytes = hmac(format!("AWS4{}", self.set.secret_key).as_bytes(), &date);
        for part in [region, "s3", "aws4_request"] {
            key_bytes = hmac(&key_bytes, part);
        }
        let signature = hex(&hmac(&key_bytes, &to_sign));
        let auth = format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature={signature}",
            self.set.access_key
        );
        Ok(self
            .http
            .request(method, u)
            .header("x-amz-date", amz_date)
            .header("x-amz-content-sha256", payload_hash)
            .header("authorization", auth))
    }

    async fn check(resp: reqwest::Response, what: &str) -> Result<reqwest::Response, String> {
        if resp.status().is_success() {
            return Ok(resp);
        }
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        let code = xml_values(&body, "Code").into_iter().next();
        let msg = xml_values(&body, "Message").into_iter().next();
        let detail = match (code, msg) {
            (Some(c), Some(m)) => format!("{c}: {m}"),
            (Some(c), None) => c,
            _ => body.chars().take(200).collect(),
        };
        Err(format!("{what}: HTTP {status} {detail}").trim().to_string())
    }

    async fn put_file(&self, key: &str, path: &std::path::Path, size: u64) -> Result<(), String> {
        let file = tokio::fs::File::open(path).await.map_err(|e| e.to_string())?;
        let resp = self
            .request(reqwest::Method::PUT, key, "", "UNSIGNED-PAYLOAD")?
            .header("content-length", size)
            .header("content-type", "application/gzip")
            .timeout(std::time::Duration::from_secs(4 * 3600))
            .body(reqwest::Body::from(file))
            .send()
            .await
            .map_err(|e| net("upload", &e))?;
        Self::check(resp, "upload").await.map(|_| ())
    }

    async fn put_bytes(&self, key: &str, body: Vec<u8>, content_type: &str) -> Result<(), String> {
        let resp = self
            .request(reqwest::Method::PUT, key, "", &hex(&Sha256::digest(&body)))?
            .header("content-length", body.len())
            .header("content-type", content_type)
            .timeout(std::time::Duration::from_secs(600))
            .body(body)
            .send()
            .await
            .map_err(|e| net("write", &e))?;
        Self::check(resp, "write").await.map(|_| ())
    }

    async fn get(&self, key: &str) -> Result<Vec<u8>, String> {
        let resp = self
            .request(reqwest::Method::GET, key, "", EMPTY_SHA256)?
            .timeout(std::time::Duration::from_secs(600))
            .send()
            .await
            .map_err(|e| net("download", &e))?;
        let resp = Self::check(resp, &format!("download {key}")).await?;
        resp.bytes().await.map(|b| b.to_vec()).map_err(|e| format!("download: {e}"))
    }

    async fn delete(&self, key: &str) -> Result<(), String> {
        let resp = self
            .request(reqwest::Method::DELETE, key, "", EMPTY_SHA256)?
            .timeout(std::time::Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| net("delete", &e))?;
        Self::check(resp, "delete").await.map(|_| ())
    }

    /// Every object key under a prefix (1000 per request).
    async fn list(&self, prefix: &str) -> Result<Vec<String>, String> {
        let mut keys = Vec::new();
        let mut token: Option<String> = None;
        loop {
            // Query parameters in sorted order, as the signature wants them.
            let query = match &token {
                Some(t) => format!("continuation-token={}&list-type=2&prefix={}", s3_encode(t, false), s3_encode(prefix, false)),
                None => format!("list-type=2&prefix={}", s3_encode(prefix, false)),
            };
            let resp = self
                .request(reqwest::Method::GET, "", &query, EMPTY_SHA256)?
                .timeout(std::time::Duration::from_secs(60))
                .send()
                .await
                .map_err(|e| net("list", &e))?;
            let body = Self::check(resp, "list").await?.text().await.map_err(|e| e.to_string())?;
            keys.extend(xml_values(&body, "Key"));
            let truncated = xml_values(&body, "IsTruncated").first().is_some_and(|t| t == "true");
            token = xml_values(&body, "NextContinuationToken").into_iter().next();
            if !truncated || token.is_none() {
                return Ok(keys);
            }
        }
    }
}

/// A network error with its cause ("connection refused", "dns error…"):
/// reqwest's own text only says that sending failed.
fn net(what: &str, e: &reqwest::Error) -> String {
    let mut msg = format!("{what}: could not reach the S3 server");
    let mut src = std::error::Error::source(e);
    while let Some(s) = src {
        msg = format!("{msg}: {s}");
        src = s.source();
    }
    if e.is_timeout() {
        msg.push_str(" (timed out)");
    }
    if msg.contains("UnknownIssuer") {
        msg.push_str(&untrusted(crate::extraca::loaded().map(|ca| ca.path.as_str())));
    }
    msg
}

/// What to do when nobody PoPosta trusts signed the S3 server's certificate.
fn untrusted(extra_ca: Option<&str>) -> String {
    let setting = crate::extraca::SETTING;
    match extra_ca {
        None => format!(". PoPosta doesn't know the certificate authority (CA) that signed this server's certificate. If it is your own CA, put its root certificate (PEM) in a file and set {setting} to it: see https://poposta.com/configure.md"),
        Some(path) => format!(". Neither a public certificate authority (CA) nor one in {path} ({setting}) signed this server's certificate. Check that the file holds the root certificate of the right CA, and that the S3 server sends its intermediate certificates"),
    }
}

/// The text of every `<tag>…</tag>` (S3 answers are simple XML).
fn xml_values(xml: &str, tag: &str) -> Vec<String> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(a) = rest.find(&open) {
        let after = &rest[a + open.len()..];
        let Some(b) = after.find(&close) else { break };
        out.push(after[..b].replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'"));
        rest = &after[b + close.len()..];
    }
    out
}

fn folder(set: &Settings) -> String {
    let p = set.prefix.trim().trim_matches('/');
    if p.is_empty() { String::new() } else { format!("{p}/") }
}

// ---------------------------------------------------------------------------
// Dump
// ---------------------------------------------------------------------------

/// libpq environment for the app's own database connection.
fn pg_env(database_url: &str) -> Result<Vec<(&'static str, String)>, String> {
    let u = url::Url::parse(database_url).map_err(|e| format!("DATABASE_URL: {e}"))?;
    let decode = |s: &str| url::form_urlencoded::parse(format!("x={s}").as_bytes()).next().map(|(_, v)| v.into_owned()).unwrap_or_default();
    let mut env = vec![
        ("PGHOST", u.host_str().unwrap_or("127.0.0.1").to_string()),
        ("PGPORT", u.port().unwrap_or(5432).to_string()),
        ("PGUSER", decode(u.username())),
        ("PGDATABASE", u.path().trim_start_matches('/').to_string()),
    ];
    if let Some(p) = u.password() {
        env.push(("PGPASSWORD", decode(p)));
    }
    for (k, v) in u.query_pairs() {
        if k == "sslmode" {
            env.push(("PGSSLMODE", v.into_owned()));
        }
    }
    Ok(env)
}

/// Can pg_dumpall back up this Postgres? (It must not be older.)
async fn tools_problem(db: &sqlx::PgPool) -> Option<String> {
    let out = tokio::process::Command::new("pg_dumpall").arg("--version").output().await;
    let version = match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).to_string(),
        _ => return Some("pg_dumpall is not installed where PoPosta runs (the PostgreSQL client tools are needed).".into()),
    };
    let tool_major: Option<u32> = version.split_whitespace().last().and_then(|v| v.split('.').next()).and_then(|v| v.parse().ok());
    let server: Option<(String,)> = sqlx::query_as("SHOW server_version_num").fetch_optional(db).await.ok().flatten();
    let server_major = server.and_then(|(v,)| v.parse::<u32>().ok()).map(|n| n / 10000);
    if let (Some(t), Some(s)) = (tool_major, server_major) {
        if t < s {
            return Some(format!("pg_dumpall is version {t}, older than the database (PostgreSQL {s}). Install PostgreSQL {s} client tools."));
        }
    }
    if tokio::process::Command::new("gzip").arg("--version").output().await.map(|o| !o.status.success()).unwrap_or(true) {
        return Some("gzip is not installed where PoPosta runs.".into());
    }
    None
}

async fn databases(db: &sqlx::PgPool) -> ApiResult<Vec<BackupDatabase>> {
    let rows: Vec<(String, i64)> =
        sqlx::query_as("SELECT datname, pg_database_size(datname) FROM pg_database WHERE NOT datistemplate AND datname <> 'postgres' ORDER BY datname")
            .fetch_all(db)
            .await?;
    Ok(rows.into_iter().map(|(name, size_bytes)| BackupDatabase { name, size_bytes }).collect())
}

/// The same server, another database.
fn db_url(database_url: &str, name: &str) -> Result<String, String> {
    let mut u = url::Url::parse(database_url).map_err(|e| format!("DATABASE_URL: {e}"))?;
    u.set_path(&format!("/{name}"));
    Ok(u.into())
}

/// The databases that hold a Stalwart store: its mail files are in the
/// table `t` (hash → contents), its search index in `s_email`.
async fn mail_stores(database_url: &str, names: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for name in names {
        let Ok(url) = db_url(database_url, name) else { continue };
        let Ok(mut c) = sqlx::PgConnection::connect(&url).await else { continue };
        let n: Option<i64> = sqlx::query_scalar(
            "SELECT count(*) FROM information_schema.columns WHERE table_schema = 'public'
               AND ((table_name = 't' AND column_name IN ('k', 'v')) OR (table_name = 's_email' AND column_name = 'accid'))",
        )
        .fetch_one(&mut c)
        .await
        .ok();
        if n == Some(3) {
            out.push(name.clone());
        }
        let _ = c.close().await;
    }
    out
}

/// What the SQL file holds.
enum Dump {
    /// Everything (pg_dumpall).
    All,
    /// Roles, then each database, without the contents of the mail files
    /// in `stores` (they go up separately).
    WithoutMailFiles { dbs: Vec<String>, stores: Vec<String> },
}

/// Writes the SQL file, gzipped; returns its size.
async fn dump(database_url: &str, path: &std::path::Path, what: Dump) -> Result<u64, String> {
    let env = pg_env(database_url)?;
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        use std::os::fd::OwnedFd;
        use std::process::{Command, Stdio};
        let out = std::fs::File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut gz = Command::new("gzip").arg("-6").stdin(Stdio::piped()).stdout(out).spawn().map_err(|e| format!("gzip: {e}"))?;
        let gz_in: OwnedFd = gz.stdin.take().ok_or("gzip: no input")?.into();
        // Each tool writes its part into the one gzip stream, in turn.
        let run = |cmd: &mut Command, what: &str| -> Result<(), String> {
            let to_gzip = gz_in.try_clone().map_err(|e| e.to_string())?;
            let res = cmd
                .envs(env.clone())
                .stdout(Stdio::from(to_gzip))
                .stderr(Stdio::piped())
                .output()
                .map_err(|e| format!("{what}: {e}"))?;
            if res.status.success() {
                Ok(())
            } else {
                let err = String::from_utf8_lossy(&res.stderr);
                Err(format!("{what} failed: {}", err.trim().chars().take(400).collect::<String>()))
            }
        };
        let result = match &what {
            Dump::All => run(Command::new("pg_dumpall").args(["--clean", "--if-exists", "--quote-all-identifiers"]), "pg_dumpall"),
            Dump::WithoutMailFiles { dbs, stores } => (|| {
                run(Command::new("pg_dumpall").args(["--globals-only", "--clean", "--if-exists", "--quote-all-identifiers"]), "pg_dumpall")?;
                for db in dbs {
                    let mut cmd = Command::new("pg_dump");
                    cmd.args(["--create", "--clean", "--if-exists", "--quote-all-identifiers"]);
                    if stores.contains(db) {
                        cmd.arg("--exclude-table-data=public.t");
                    }
                    cmd.arg(format!("--dbname={db}"));
                    run(&mut cmd, &format!("pg_dump {db}"))?;
                }
                Ok(())
            })(),
        };
        drop(gz_in);
        let gz_ok = gz.wait().map_err(|e| format!("gzip: {e}"))?.success();
        result?;
        if !gz_ok {
            return Err("gzip failed".into());
        }
        std::fs::metadata(&path).map(|m| m.len()).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Uploads the mail files of one Stalwart database that the bucket doesn't
/// have yet; adds every one there now to `list` ("database/hash").
/// Returns (files uploaded, bytes).
async fn upload_mail_files(s3: &S3, mail_dir: &str, db: &str, pool: &sqlx::PgPool, have: &mut HashSet<String>, list: &mut BTreeSet<String>) -> Result<(u64, u64), String> {
    let keys: Vec<Vec<u8>> = sqlx::query_scalar("SELECT k FROM t").fetch_all(pool).await.map_err(|e| format!("{db}: {e}"))?;
    let missing: Vec<String> = keys.iter().map(|k| hex(k)).filter(|h| !have.contains(h)).collect();
    let results: Vec<Result<(String, Option<usize>), String>> = futures::stream::iter(missing.into_iter().map(|h| async move {
        let k = unhex(&h).unwrap_or_default();
        let v: Option<Vec<u8>> = sqlx::query_scalar("SELECT v FROM t WHERE k = $1").bind(k).fetch_optional(pool).await.map_err(|e| format!("{db}: {e}"))?;
        match v {
            // Deleted since the list was made.
            None => Ok((h, None)),
            Some(v) => {
                let n = v.len();
                s3.put_bytes(&format!("{mail_dir}{db}/{h}"), v, "application/octet-stream").await?;
                Ok((h, Some(n)))
            }
        }
    }))
    .buffer_unordered(PARALLEL)
    .collect()
    .await;
    let (mut files, mut bytes) = (0, 0);
    let mut first_error = None;
    for r in results {
        match r {
            Ok((h, Some(n))) => {
                have.insert(h);
                files += 1;
                bytes += n as u64;
            }
            Ok((_, None)) => {}
            Err(e) => {
                first_error.get_or_insert(e);
            }
        }
    }
    if let Some(e) = first_error {
        return Err(e);
    }
    for k in &keys {
        let h = hex(k);
        if have.contains(&h) {
            list.insert(format!("{db}/{h}"));
        }
    }
    Ok((files, bytes))
}

/// Location, size and a note for the run.
type Done = (String, u64, Option<String>);

/// One backup in the configured mode.
async fn backup(s: &AppState, set: &Settings, run_id: i64) -> Result<Done, String> {
    let stem = Utc::now().format("%Y-%m-%d-%H%M%S").to_string();
    let dir = std::env::temp_dir().join(format!("poposta-backup-{run_id}"));
    tokio::fs::create_dir_all(&dir).await.map_err(|e| e.to_string())?;
    // The dump holds all mail and secrets: only PoPosta's own user may read it.
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).await.map_err(|e| e.to_string())?;
    }
    let path = dir.join("backup.sql.gz");
    let result = async {
        let s3 = S3::new(set.clone())?;
        let folder = folder(set);
        match set.mode.as_str() {
            backup_mode::SINGLE => {
                let size = dump(&s.cfg.database_url, &path, Dump::All).await?;
                let key = format!("{folder}{SINGLE_NAME}");
                s3.put_file(&key, &path, size).await?;
                Ok((format!("{}/{key}", set.bucket), size, Some("full copy, replaces the previous one".into())))
            }
            backup_mode::COPIES => {
                let size = dump(&s.cfg.database_url, &path, Dump::All).await?;
                let key = format!("{folder}{FILE_PREFIX}{stem}{FILE_SUFFIX}");
                s3.put_file(&key, &path, size).await?;
                prune(&s3, set).await;
                Ok((format!("{}/{key}", set.bucket), size, Some("full copy".into())))
            }
            _ => incremental(s, set, &s3, &folder, &stem, &path).await,
        }
    }
    .await;
    let _ = tokio::fs::remove_dir_all(&dir).await;
    result
}

/// Mail files first (only the new ones), then the SQL file, then the mail
/// files that arrived meanwhile, the list, and pruning.
async fn incremental(s: &AppState, set: &Settings, s3: &S3, folder: &str, stem: &str, path: &std::path::Path) -> Result<Done, String> {
    let dbs: Vec<String> = databases(&s.db).await.map_err(|e| format!("{e:?}"))?.into_iter().map(|d| d.name).collect();
    let stores = mail_stores(&s.cfg.database_url, &dbs).await;
    let mail_dir = format!("{folder}{MAIL_DIR}");
    let mut list = BTreeSet::new();
    let (mut files, mut bytes) = (0u64, 0u64);
    let mut open = Vec::new();
    for db in &stores {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(PARALLEL as u32)
            .connect(&db_url(&s.cfg.database_url, db)?)
            .await
            .map_err(|e| format!("{db}: {e}"))?;
        let prefix = format!("{mail_dir}{db}/");
        let mut have: HashSet<String> = s3.list(&prefix).await?.into_iter().filter_map(|k| k.strip_prefix(&prefix).map(str::to_string)).collect();
        let (f, b) = upload_mail_files(s3, &mail_dir, db, &pool, &mut have, &mut list).await?;
        files += f;
        bytes += b;
        open.push((db.clone(), pool, have));
    }
    let size = dump(&s.cfg.database_url, path, Dump::WithoutMailFiles { dbs, stores: stores.clone() }).await?;
    for (db, pool, have) in open.iter_mut() {
        let (f, b) = upload_mail_files(s3, &mail_dir, db, pool, have, &mut list).await?;
        files += f;
        bytes += b;
        pool.close().await;
    }
    if !stores.is_empty() {
        let text: String = list.iter().map(|l| format!("{l}\n")).collect();
        s3.put_bytes(&format!("{folder}{FILE_PREFIX}{stem}{LIST_SUFFIX}"), gzip(text.as_bytes()), "application/gzip").await?;
    }
    let key = format!("{folder}{FILE_PREFIX}{stem}{FILE_SUFFIX}");
    s3.put_file(&key, path, size).await?;
    prune(s3, set).await;
    let note = if stores.is_empty() {
        "database only: the mail is not in this database server".to_string()
    } else {
        format!("{files} new mail files ({}); the backup needs {} mail files", human(bytes), list.len())
    };
    Ok((format!("{}/{key}", set.bucket), size, Some(note)))
}

/// "2026-12-06-030000" from a dated backup file name, and whether it is the
/// list of mail files.
fn dated(name: &str) -> Option<(&str, bool)> {
    let rest = name.strip_prefix(FILE_PREFIX)?;
    if !rest.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    if let Some(stem) = rest.strip_suffix(FILE_SUFFIX) {
        Some((stem, false))
    } else {
        rest.strip_suffix(LIST_SUFFIX).map(|stem| (stem, true))
    }
}

/// Deletes dated backups beyond the newest `keep_last` (only our files), then
/// the mail files no kept backup needs.
async fn prune(s3: &S3, set: &Settings) {
    let keep = set.keep_last.max(1) as usize;
    let dir = folder(set);
    let keys = match s3.list(&format!("{dir}{FILE_PREFIX}")).await {
        Ok(k) => k,
        Err(e) => return tracing::warn!(error = %e, "backup: could not list old backups"),
    };
    let names: Vec<(&String, &str, bool)> =
        keys.iter().filter_map(|k| k.strip_prefix(&dir).filter(|n| !n.contains('/')).and_then(dated).map(|(stem, list)| (k, stem, list))).collect();
    let mut stems: Vec<&str> = names.iter().filter(|(_, _, list)| !list).map(|(_, stem, _)| *stem).collect();
    stems.sort();
    let kept: HashSet<&str> = stems.iter().rev().take(keep).copied().collect();
    for (key, stem, _) in &names {
        if !kept.contains(stem) {
            if let Err(e) = s3.delete(key).await {
                tracing::warn!(key = %key, error = %e, "backup: could not delete an old backup");
            }
        }
    }
    // Mail files: keep every one a kept backup lists.
    let mail_dir = format!("{dir}{MAIL_DIR}");
    let files = match s3.list(&mail_dir).await {
        Ok(f) if !f.is_empty() => f,
        Ok(_) => return,
        Err(e) => return tracing::warn!(error = %e, "backup: could not list mail files"),
    };
    let mut needed = HashSet::new();
    for (key, stem, list) in &names {
        if *list && kept.contains(stem) {
            match s3.get(key).await.and_then(|b| gunzip(&b)) {
                Ok(text) => needed.extend(text.lines().map(|l| format!("{mail_dir}{l}"))),
                // Unsure what is needed: delete nothing.
                Err(e) => return tracing::warn!(key = %key, error = %e, "backup: could not read a list of mail files"),
            }
        }
    }
    let mut deleted = 0;
    for f in files.iter().filter(|f| !needed.contains(*f)) {
        match s3.delete(f).await {
            Ok(()) => deleted += 1,
            Err(e) => tracing::warn!(key = %f, error = %e, "backup: could not delete a mail file"),
        }
    }
    if deleted > 0 {
        tracing::info!(deleted, "backup: deleted mail files no kept backup needs");
    }
}

/// `poposta-server restore-mail-files [backup]`: after loading the SQL file
/// of an incremental backup, puts back the mail files it lists (from the
/// S3 server in the restored backup settings). Without a name: the newest.
pub async fn restore_mail_files_cli(db: &sqlx::PgPool, database_url: &str, args: &[String]) -> anyhow::Result<()> {
    let set = settings(db).await.map_err(|e| anyhow::anyhow!("{e:?}"))?.ok_or_else(|| anyhow::anyhow!("no backup settings in this database"))?;
    let s3 = S3::new(set.clone()).map_err(anyhow::Error::msg)?;
    let dir = folder(&set);
    let keys = s3.list(&format!("{dir}{FILE_PREFIX}")).await.map_err(anyhow::Error::msg)?;
    let mut lists: Vec<(&str, &String)> = keys.iter().filter_map(|k| k.strip_prefix(&dir).and_then(dated).filter(|(_, l)| *l).map(|(stem, _)| (stem, k))).collect();
    lists.sort();
    let chosen = match args.first() {
        Some(name) => {
            let name = name.rsplit('/').next().unwrap_or(name);
            let stem = dated(name).map(|(s, _)| s).unwrap_or(name);
            lists.iter().find(|(s, _)| *s == stem).ok_or_else(|| anyhow::anyhow!("no list of mail files for backup {stem} in {}/{dir}", set.bucket))?.1
        }
        None => lists.last().ok_or_else(|| anyhow::anyhow!("no incremental backup in {}/{dir}", set.bucket))?.1,
    };
    println!("Mail files listed in {}/{chosen}", set.bucket);
    let text = gunzip(&s3.get(chosen).await.map_err(anyhow::Error::msg)?).map_err(anyhow::Error::msg)?;
    let mut by_db: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for line in text.lines() {
        if let Some((d, h)) = line.split_once('/') {
            by_db.entry(d).or_default().push(h);
        }
    }
    let mail_dir = format!("{dir}{MAIL_DIR}");
    for (name, hashes) in by_db {
        let pool = sqlx::postgres::PgPoolOptions::new().max_connections(PARALLEL as u32).connect(&db_url(database_url, name).map_err(anyhow::Error::msg)?).await?;
        let present: HashSet<String> = sqlx::query_scalar::<_, Vec<u8>>("SELECT k FROM t").fetch_all(&pool).await?.iter().map(|k| hex(k)).collect();
        let missing: Vec<&str> = hashes.iter().copied().filter(|h| !present.contains(*h)).collect();
        println!("{name}: {} mail files, {} to download", hashes.len(), missing.len());
        let (s3, pool, mail_dir) = (&s3, &pool, &mail_dir);
        let mut done = 0usize;
        let mut failed = 0usize;
        let mut results = futures::stream::iter(missing.iter().map(|h| async move {
            let body = s3.get(&format!("{mail_dir}{name}/{h}")).await?;
            sqlx::query("INSERT INTO t (k, v) VALUES ($1, $2) ON CONFLICT DO NOTHING")
                .bind(unhex(h).unwrap_or_default())
                .bind(body)
                .execute(pool)
                .await
                .map_err(|e| e.to_string())?;
            Ok::<_, String>(())
        }))
        .buffer_unordered(PARALLEL);
        while let Some(r) = results.next().await {
            done += 1;
            if let Err(e) = r {
                failed += 1;
                eprintln!("  {e}");
            }
            if done % 500 == 0 {
                println!("  {done} of {}", missing.len());
            }
        }
        pool.close().await;
        println!("{name}: done, {} restored{}", done - failed, if failed > 0 { format!(", {failed} failed (run again to retry)") } else { String::new() });
        if failed > 0 {
            anyhow::bail!("{failed} mail files could not be restored");
        }
    }
    Ok(())
}

/// Starts a backup in the background unless one is running.
async fn start(s: &AppState, trigger: &str, by: Option<Uuid>) -> ApiResult<bool> {
    let Some(set) = settings(&s.db).await? else {
        return Err(AppError::BadRequest("Set up the S3 server first".into()));
    };
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Ok(false);
    }
    let dbs: Vec<String> = databases(&s.db).await.map(|d| d.into_iter().map(|d| d.name).collect()).unwrap_or_default();
    let id: (i64,) = match sqlx::query_as("INSERT INTO backup_runs (trigger, databases, started_by, mode) VALUES ($1, $2, $3, $4) RETURNING id")
        .bind(trigger)
        .bind(&dbs)
        .bind(by)
        .bind(&set.mode)
        .fetch_one(&s.db)
        .await
    {
        Ok(id) => id,
        Err(e) => {
            RUNNING.store(false, Ordering::SeqCst);
            return Err(e.into());
        }
    };
    let s = s.clone();
    tokio::spawn(async move {
        let r = backup(&s, &set, id.0).await;
        let (status, location, size, note, error) = match r {
            Ok((loc, size, note)) => ("ok", Some(loc), Some(size as i64), note, None),
            Err(e) => ("failed", None, None, None, Some(e)),
        };
        if let Some(e) = &error {
            tracing::warn!(error = %e, "backup failed");
        } else {
            tracing::info!(location = ?location, size = ?size, "backup done");
        }
        let _ = sqlx::query("UPDATE backup_runs SET status = $2, location = $3, size_bytes = $4, error = $5, note = $6, finished_at = now() WHERE id = $1")
            .bind(id.0)
            .bind(status)
            .bind(location)
            .bind(size)
            .bind(error)
            .bind(note)
            .execute(&s.db)
            .await;
        RUNNING.store(false, Ordering::SeqCst);
    });
    Ok(true)
}

/// Daily backups at the set time.
pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        // Runs cut short by a restart.
        let _ = sqlx::query("UPDATE backup_runs SET status = 'failed', error = 'PoPosta restarted during the backup', finished_at = now() WHERE status = 'running'")
            .execute(&state.db)
            .await;
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            let Ok(Some(set)) = settings(&state.db).await else { continue };
            if !set.enabled {
                continue;
            }
            let last: Option<DateTime<Utc>> = sqlx::query_scalar("SELECT max(started_at) FROM backup_runs WHERE trigger = 'schedule'")
                .fetch_one(&state.db)
                .await
                .ok()
                .flatten();
            // Due: the first run time after the last scheduled backup (or
            // after the settings were last saved) has passed.
            let since = match last {
                Some(t) => t,
                None => match sqlx::query_scalar::<_, DateTime<Utc>>("SELECT updated_at FROM backup_settings").fetch_one(&state.db).await {
                    Ok(t) => t,
                    Err(_) => continue,
                },
            };
            if next_run(&set, since).is_some_and(|due| due <= Utc::now()) {
                if let Err(e) = start(&state, "schedule", None).await {
                    tracing::warn!(error = ?e, "backup: could not start");
                }
            }
        }
    });
}

// ---------------------------------------------------------------------------
// API
// ---------------------------------------------------------------------------

fn ms(t: DateTime<Utc>) -> i64 {
    t.timestamp_millis()
}

/// GET /api/v1/admin/backup
pub async fn overview(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<BackupOverview>> {
    require_admin(&user)?;
    let set = settings(&s.db).await?;
    type RunRow = (i64, DateTime<Utc>, Option<DateTime<Utc>>, String, String, Option<String>, Option<i64>, Vec<String>, Option<String>, String, Option<String>);
    let runs: Vec<RunRow> = sqlx::query_as(
        "SELECT id, started_at, finished_at, trigger, status, location, size_bytes, databases, error, mode, note FROM backup_runs ORDER BY started_at DESC LIMIT 30",
    )
    .fetch_all(&s.db)
    .await?;
    let dbs = databases(&s.db).await?;
    let names: Vec<String> = dbs.iter().map(|d| d.name.clone()).collect();
    let mail_included = !mail_stores(&s.cfg.database_url, &names).await.is_empty();
    Ok(Json(BackupOverview {
        next_run: set.as_ref().filter(|x| x.enabled).and_then(|x| next_run(x, Utc::now())).map(ms),
        settings: set.map(|x| BackupSettings {
            enabled: x.enabled,
            endpoint: x.endpoint,
            region: x.region,
            bucket: x.bucket,
            prefix: x.prefix,
            access_key: x.access_key,
            secret_set: !x.secret_key.is_empty(),
            path_style: x.path_style,
            time: hhmm(x.time_minute),
            timezone: x.timezone,
            keep_last: x.keep_last.max(1) as u32,
            mode: x.mode,
        }),
        runs: runs
            .into_iter()
            .map(|(id, started, finished, trigger, status, location, size_bytes, databases, error, mode, note)| BackupRun {
                id,
                started_at: ms(started),
                finished_at: finished.map(ms),
                trigger,
                status,
                location,
                size_bytes,
                databases,
                error,
                mode,
                note,
            })
            .collect(),
        databases: dbs,
        mail_included,
        tools_error: tools_problem(&s.db).await,
    }))
}

fn parse_hhmm(s: &str) -> Option<i32> {
    let (h, m) = s.trim().split_once(':')?;
    let (h, m): (i32, i32) = (h.parse().ok()?, m.parse().ok()?);
    ((0..24).contains(&h) && (0..60).contains(&m)).then_some(h * 60 + m)
}

/// Checks an update; the stored secret is kept when none is given.
async fn validated(db: &sqlx::PgPool, req: &BackupSettingsUpdate) -> ApiResult<Settings> {
    let endpoint = req.endpoint.trim().trim_end_matches('/').to_string();
    let u = url::Url::parse(&endpoint).map_err(|_| AppError::BadRequest("Enter the S3 address like https://s3.example.com".into()))?;
    if !matches!(u.scheme(), "https" | "http") || u.host_str().is_none() {
        return Err(AppError::BadRequest("Enter the S3 address like https://s3.example.com".into()));
    }
    let bucket = req.bucket.trim().to_string();
    if bucket.is_empty() || bucket.contains('/') {
        return Err(AppError::BadRequest("Enter the bucket name (without slashes)".into()));
    }
    if req.access_key.trim().is_empty() {
        return Err(AppError::BadRequest("Enter the access key".into()));
    }
    let secret_key = match req.secret_key.trim() {
        "" => settings(db).await?.map(|x| x.secret_key).filter(|x| !x.is_empty()).ok_or_else(|| AppError::BadRequest("Enter the secret key".into()))?,
        k => k.to_string(),
    };
    let time_minute = parse_hhmm(&req.time).ok_or_else(|| AppError::BadRequest("Enter the time like 03:00".into()))?;
    let timezone = req.timezone.trim().to_string();
    if timezone.parse::<Tz>().is_err() {
        return Err(AppError::BadRequest(format!("Unknown time zone \"{timezone}\". Use a name like Europe/Budapest")));
    }
    if !(1..=1000).contains(&req.keep_last) {
        return Err(AppError::BadRequest("Keep between 1 and 1000 backups".into()));
    }
    if ![backup_mode::INCREMENTAL, backup_mode::COPIES, backup_mode::SINGLE].contains(&req.mode.as_str()) {
        return Err(AppError::BadRequest("Choose how backups are kept".into()));
    }
    Ok(Settings {
        enabled: req.enabled,
        endpoint,
        region: Some(req.region.trim()).filter(|r| !r.is_empty()).unwrap_or("us-east-1").to_string(),
        bucket,
        prefix: req.prefix.trim().trim_matches('/').to_string(),
        access_key: req.access_key.trim().to_string(),
        secret_key,
        path_style: req.path_style,
        time_minute,
        timezone,
        keep_last: req.keep_last as i32,
        mode: req.mode.clone(),
    })
}

/// PUT /api/v1/admin/backup
pub async fn save(State(s): State<AppState>, user: CurrentUser, Json(req): Json<BackupSettingsUpdate>) -> ApiResult<Json<ActionResult>> {
    require_admin(&user)?;
    let x = validated(&s.db, &req).await?;
    sqlx::query(
        "INSERT INTO backup_settings (id, enabled, endpoint, region, bucket, prefix, access_key, secret_key, path_style, time_minute, timezone, keep_last, updated_by, mode, updated_at)
         VALUES (true, $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, now())
         ON CONFLICT (id) DO UPDATE SET enabled = EXCLUDED.enabled, endpoint = EXCLUDED.endpoint, region = EXCLUDED.region, bucket = EXCLUDED.bucket,
            prefix = EXCLUDED.prefix, access_key = EXCLUDED.access_key, secret_key = EXCLUDED.secret_key, path_style = EXCLUDED.path_style,
            time_minute = EXCLUDED.time_minute, timezone = EXCLUDED.timezone, keep_last = EXCLUDED.keep_last,
            updated_by = EXCLUDED.updated_by, mode = EXCLUDED.mode, updated_at = now()",
    )
    .bind(x.enabled)
    .bind(&x.endpoint)
    .bind(&x.region)
    .bind(&x.bucket)
    .bind(&x.prefix)
    .bind(&x.access_key)
    .bind(&x.secret_key)
    .bind(x.path_style)
    .bind(x.time_minute)
    .bind(&x.timezone)
    .bind(x.keep_last)
    .bind(user.id)
    .bind(&x.mode)
    .execute(&s.db)
    .await?;
    let detail = format!("{}/{} daily {} {}, {}, keep {}", x.endpoint, x.bucket, hhmm(x.time_minute), if x.enabled { "on" } else { "off" }, x.mode, x.keep_last);
    crate::admin::audit(&s.db, Some(user.id), None, "backup.settings_changed", None, Some(&detail), "web").await?;
    let msg = if x.enabled { format!("Backup settings saved: daily at {}", hhmm(x.time_minute)) } else { "Backup settings saved (automatic backup is off)".into() };
    Ok(Json(ActionResult { undo_token: None, message: msg }))
}

/// POST /api/v1/admin/backup/test — writes and deletes a small file with
/// the settings in the form (not yet saved).
pub async fn test(State(s): State<AppState>, user: CurrentUser, Json(req): Json<BackupSettingsUpdate>) -> ApiResult<Json<ActionResult>> {
    require_admin(&user)?;
    let x = validated(&s.db, &req).await?;
    let s3 = S3::new(x.clone()).map_err(AppError::BadRequest)?;
    let key = format!("{}.poposta-write-test", folder(&x));
    let r = async {
        s3.put_bytes(&key, b"PoPosta backup test\n".to_vec(), "text/plain").await?;
        s3.list(&folder(&x)).await?;
        s3.delete(&key).await
    };
    match tokio::time::timeout(std::time::Duration::from_secs(30), r).await {
        Ok(Ok(())) => Ok(Json(ActionResult { undo_token: None, message: format!("Connected: PoPosta can write to {}/{}", x.bucket, folder(&x)) })),
        Ok(Err(e)) => Err(AppError::BadRequest(format!("The test failed. {e}"))),
        Err(_) => Err(AppError::BadRequest("The test failed: the S3 server didn't answer within 30 seconds. Check the address, and that this server can reach it (firewall, VPN).".into())),
    }
}

/// POST /api/v1/admin/backup/run — a backup now.
pub async fn run_now(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<ActionResult>> {
    require_admin(&user)?;
    if let Some(p) = tools_problem(&s.db).await {
        return Err(AppError::BadRequest(p));
    }
    let started = start(&s, "manual", Some(user.id)).await?;
    crate::admin::audit(&s.db, Some(user.id), None, "backup.started", None, None, "web").await?;
    let message = if started { "Backup started: it takes a minute or two" } else { "A backup is already running" };
    Ok(Json(ActionResult { undo_token: None, message: message.into() }))
}

/// For the health page: is the last backup recent?
pub async fn health(db: &sqlx::PgPool) -> Option<(bool, String)> {
    let set = settings(db).await.ok()??;
    if !set.enabled {
        return Some((false, "automatic backup is off".into()));
    }
    let last: Option<(DateTime<Utc>,)> =
        sqlx::query_as("SELECT finished_at FROM backup_runs WHERE status = 'ok' ORDER BY finished_at DESC LIMIT 1").fetch_optional(db).await.ok()?;
    let failed: Option<(String,)> = sqlx::query_as("SELECT coalesce(error, '') FROM backup_runs WHERE status = 'failed' ORDER BY started_at DESC LIMIT 1")
        .fetch_optional(db)
        .await
        .ok()?;
    match last {
        Some((t,)) if Utc::now() - t < Duration::hours(30) => Some((true, format!("last backup {} ago", ago(Utc::now() - t)))),
        Some((t,)) => Some((false, format!("last successful backup {} ago{}", ago(Utc::now() - t), failed.map(|(e,)| format!("; last error: {e}")).unwrap_or_default()))),
        None => Some((false, format!("no successful backup yet{}", failed.map(|(e,)| format!("; last error: {e}")).unwrap_or_default()))),
    }
}

fn ago(d: Duration) -> String {
    if d.num_hours() < 1 {
        format!("{} min", d.num_minutes().max(0))
    } else if d.num_hours() < 48 {
        format!("{} h", d.num_hours())
    } else {
        format!("{} days", d.num_days())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set() -> Settings {
        Settings {
            enabled: true,
            endpoint: "https://s3.example.com:9000".into(),
            region: "eu-central-1".into(),
            bucket: "backups".into(),
            prefix: "poposta".into(),
            access_key: "AKIDEXAMPLE".into(),
            secret_key: "secret".into(),
            path_style: true,
            time_minute: 180,
            timezone: "Europe/Budapest".into(),
            keep_last: 14,
            mode: "incremental".into(),
        }
    }

    #[test]
    fn urls_and_schedule() {
        let s3 = S3::new(set()).unwrap();
        assert_eq!(s3.url("poposta/a b.sql.gz").unwrap().as_str(), "https://s3.example.com:9000/backups/poposta/a%20b.sql.gz");
        let mut v = set();
        v.path_style = false;
        assert_eq!(S3::new(v).unwrap().url("x").unwrap().as_str(), "https://backups.s3.example.com:9000/x");
        assert_eq!(folder(&set()), "poposta/");
        // 03:00 Budapest in winter is 02:00 UTC.
        let after = DateTime::parse_from_rfc3339("2026-12-06T10:00:00Z").unwrap().with_timezone(&Utc);
        assert_eq!(next_run(&set(), after).unwrap().to_rfc3339(), "2026-12-07T02:00:00+00:00");
        let early = DateTime::parse_from_rfc3339("2026-12-06T01:00:00Z").unwrap().with_timezone(&Utc);
        assert_eq!(next_run(&set(), early).unwrap().to_rfc3339(), "2026-12-06T02:00:00+00:00");
    }

    #[test]
    fn signing_key_and_xml() {
        // The example signing key from the AWS SigV4 documentation.
        let mut k = hmac(b"AWS4wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY", "20120215");
        for part in ["us-east-1", "iam", "aws4_request"] {
            k = hmac(&k, part);
        }
        assert_eq!(hex(&k), "f4780e2d9f65fa895f9c67b32ce1baf0b0d8a43505a000a1a9e090d414db404d");
        let xml = "<ListBucketResult><Contents><Key>poposta/poposta-1.sql.gz</Key></Contents><Contents><Key>a&amp;b</Key></Contents></ListBucketResult>";
        assert_eq!(xml_values(xml, "Key"), vec!["poposta/poposta-1.sql.gz", "a&b"]);
        let env = pg_env("postgres://poposta:p%40ss@127.0.0.1:5432/poposta").unwrap();
        assert!(env.contains(&("PGPASSWORD", "p@ss".into())));
        assert_eq!(s3_encode("a b/c", true), "a%20b/c");
    }

    #[test]
    fn names_hashes_and_lists() {
        assert_eq!(dated("poposta-2026-12-06-030000.sql.gz"), Some(("2026-12-06-030000", false)));
        assert_eq!(dated("poposta-2026-12-06-030000.mail-files.gz"), Some(("2026-12-06-030000", true)));
        assert_eq!(dated(SINGLE_NAME), None);
        assert_eq!(dated("poposta-x.sql.gz"), None);
        let k = [0u8, 1, 0xab, 0xff];
        assert_eq!(unhex(&hex(&k)).unwrap(), k);
        assert_eq!(unhex("abc"), None);
        assert_eq!(gunzip(&gzip(b"stalwart/00ff\n")).unwrap(), "stalwart/00ff\n");
        assert_eq!(db_url("postgres://u:p@127.0.0.1:5432/poposta?sslmode=disable", "stalwart").unwrap(), "postgres://u:p@127.0.0.1:5432/stalwart?sslmode=disable");
        assert_eq!(human(3 << 20), "3.0 MB");
    }
}

/// Against a real S3 server: POPOSTA_S3_TEST=endpoint,bucket,access,secret
/// (and POPOSTA_EXTRA_CA_FILE when its certificate comes from a private CA)
/// cargo test -p poposta-server --bins backup::live -- --ignored
#[cfg(test)]
mod live {
    use super::*;

    #[tokio::test]
    #[ignore]
    async fn live_s3_round_trip() {
        let v = std::env::var("POPOSTA_S3_TEST").expect("POPOSTA_S3_TEST");
        let p: Vec<&str> = v.split(',').collect();
        let set = Settings {
            enabled: true,
            endpoint: p[0].into(),
            region: "us-east-1".into(),
            bucket: p[1].into(),
            prefix: "poposta test".into(),
            access_key: p[2].into(),
            secret_key: p[3].into(),
            path_style: true,
            time_minute: 180,
            timezone: "UTC".into(),
            keep_last: 2,
            mode: "incremental".into(),
        };
        crate::extraca::init().unwrap();
        let s3 = S3::new(set.clone()).unwrap();
        s3.put_bytes("poposta test/.poposta-write-test", b"hello\n".to_vec(), "text/plain").await.unwrap();
        let path = std::env::temp_dir().join("poposta-live-test.sql.gz");
        for i in 0..4 {
            tokio::fs::write(&path, format!("backup {i}\n")).await.unwrap();
            let size = tokio::fs::metadata(&path).await.unwrap().len();
            s3.put_file(&format!("poposta test/poposta-2026-01-0{i}-030000.sql.gz"), &path, size).await.unwrap();
        }
        prune(&s3, &set).await;
        let keys = s3.list("poposta test/poposta-").await.unwrap();
        assert_eq!(keys, vec!["poposta test/poposta-2026-01-02-030000.sql.gz", "poposta test/poposta-2026-01-03-030000.sql.gz"]);
        assert!(s3.list("poposta test/").await.unwrap().contains(&"poposta test/.poposta-write-test".to_string()));
        for k in s3.list("poposta test/").await.unwrap() {
            s3.delete(&k).await.unwrap();
        }
        assert!(s3.list("poposta test/").await.unwrap().is_empty());
    }
}

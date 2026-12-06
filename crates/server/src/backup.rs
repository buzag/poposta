//! Backups: the whole Postgres server (PoPosta's database and Stalwart's,
//! which holds the mail when Stalwart keeps its data in Postgres) dumped
//! with `pg_dumpall`, gzipped and uploaded to an S3-compatible server, daily
//! at a set time and on demand. Old backups beyond `keep_last` are deleted.

use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError};
use crate::AppState;
use axum::extract::State;
use axum::Json;
use chrono::{DateTime, Duration, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use hmac::{Hmac, Mac};
use poposta_api_types::{ActionResult, BackupDatabase, BackupOverview, BackupRun, BackupSettings, BackupSettingsUpdate};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, Ordering};
use uuid::Uuid;

static RUNNING: AtomicBool = AtomicBool::new(false);
const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const FILE_PREFIX: &str = "poposta-";
const FILE_SUFFIX: &str = ".sql.gz";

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
}

async fn settings(db: &sqlx::PgPool) -> ApiResult<Option<Settings>> {
    Ok(sqlx::query_as(
        "SELECT enabled, endpoint, region, bucket, prefix, access_key, secret_key, path_style, time_minute, timezone, keep_last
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
    fn new(set: Settings) -> Self {
        S3 { set, http: reqwest::Client::new() }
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
            .map_err(|e| format!("upload: {e}"))?;
        Self::check(resp, "upload").await.map(|_| ())
    }

    async fn put_small(&self, key: &str, body: &'static [u8]) -> Result<(), String> {
        let resp = self
            .request(reqwest::Method::PUT, key, "", &hex(&Sha256::digest(body)))?
            .header("content-length", body.len())
            .timeout(std::time::Duration::from_secs(30))
            .body(body)
            .send()
            .await
            .map_err(|e| format!("write: {e}"))?;
        Self::check(resp, "write").await.map(|_| ())
    }

    async fn delete(&self, key: &str) -> Result<(), String> {
        let resp = self
            .request(reqwest::Method::DELETE, key, "", EMPTY_SHA256)?
            .timeout(std::time::Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| format!("delete: {e}"))?;
        Self::check(resp, "delete").await.map(|_| ())
    }

    /// Object keys under a prefix (up to 1000).
    async fn list(&self, prefix: &str) -> Result<Vec<String>, String> {
        let query = format!("list-type=2&prefix={}", s3_encode(prefix, false));
        let resp = self
            .request(reqwest::Method::GET, "", &query, EMPTY_SHA256)?
            .timeout(std::time::Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| format!("list: {e}"))?;
        let body = Self::check(resp, "list").await?.text().await.map_err(|e| e.to_string())?;
        Ok(xml_values(&body, "Key"))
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

/// Dumps every database into a gzip file; returns its size.
async fn dump(database_url: &str, path: &std::path::Path) -> Result<u64, String> {
    let env = pg_env(database_url)?;
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        use std::process::{Command, Stdio};
        let out = std::fs::File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut dump = Command::new("pg_dumpall")
            .args(["--clean", "--if-exists", "--quote-all-identifiers"])
            .envs(env)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("pg_dumpall: {e}"))?;
        let stdout = dump.stdout.take().ok_or("pg_dumpall: no output")?;
        let gz = Command::new("gzip").arg("-6").stdin(stdout).stdout(out).status().map_err(|e| format!("gzip: {e}"))?;
        let res = dump.wait_with_output().map_err(|e| format!("pg_dumpall: {e}"))?;
        if !res.status.success() {
            let err = String::from_utf8_lossy(&res.stderr);
            return Err(format!("pg_dumpall failed: {}", err.trim().chars().take(400).collect::<String>()));
        }
        if !gz.success() {
            return Err("gzip failed".into());
        }
        std::fs::metadata(&path).map(|m| m.len()).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// One backup: dump, upload, delete old ones. Returns (location, size).
async fn backup(s: &AppState, set: &Settings, run_id: i64) -> Result<(String, u64), String> {
    let name = format!("{FILE_PREFIX}{}{FILE_SUFFIX}", Utc::now().format("%Y-%m-%d-%H%M%S"));
    let dir = std::env::temp_dir().join(format!("poposta-backup-{run_id}"));
    tokio::fs::create_dir_all(&dir).await.map_err(|e| e.to_string())?;
    let path = dir.join(&name);
    let result = async {
        let size = dump(&s.cfg.database_url, &path).await?;
        let s3 = S3::new(set.clone());
        let key = format!("{}{name}", folder(set));
        s3.put_file(&key, &path, size).await?;
        prune(&s3, set).await;
        Ok((format!("{}/{key}", set.bucket), size))
    }
    .await;
    let _ = tokio::fs::remove_dir_all(&dir).await;
    result
}

/// Deletes PoPosta backups beyond the newest `keep_last` (only our files).
async fn prune(s3: &S3, set: &Settings) {
    let keep = set.keep_last.max(1) as usize;
    let dir = folder(set);
    match s3.list(&format!("{dir}{FILE_PREFIX}")).await {
        Ok(mut keys) => {
            keys.retain(|k| k.ends_with(FILE_SUFFIX) && !k[dir.len()..].contains('/'));
            keys.sort();
            let old = keys.len().saturating_sub(keep);
            for k in keys.into_iter().take(old) {
                if let Err(e) = s3.delete(&k).await {
                    tracing::warn!(key = %k, error = %e, "backup: could not delete an old backup");
                }
            }
        }
        Err(e) => tracing::warn!(error = %e, "backup: could not list old backups"),
    }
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
    let id: (i64,) = match sqlx::query_as("INSERT INTO backup_runs (trigger, databases, started_by) VALUES ($1, $2, $3) RETURNING id")
        .bind(trigger)
        .bind(&dbs)
        .bind(by)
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
        let (status, location, size, error) = match r {
            Ok((loc, size)) => ("ok", Some(loc), Some(size as i64), None),
            Err(e) => ("failed", None, None, Some(e)),
        };
        if let Some(e) = &error {
            tracing::warn!(error = %e, "backup failed");
        } else {
            tracing::info!(location = ?location, size = ?size, "backup done");
        }
        let _ = sqlx::query("UPDATE backup_runs SET status = $2, location = $3, size_bytes = $4, error = $5, finished_at = now() WHERE id = $1")
            .bind(id.0)
            .bind(status)
            .bind(location)
            .bind(size)
            .bind(error)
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
    type RunRow = (i64, DateTime<Utc>, Option<DateTime<Utc>>, String, String, Option<String>, Option<i64>, Vec<String>, Option<String>);
    let runs: Vec<RunRow> = sqlx::query_as(
        "SELECT id, started_at, finished_at, trigger, status, location, size_bytes, databases, error FROM backup_runs ORDER BY started_at DESC LIMIT 30",
    )
    .fetch_all(&s.db)
    .await?;
    let dbs = databases(&s.db).await?;
    let mail_included = dbs.iter().any(|d| d.name.contains("stalwart"));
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
        }),
        runs: runs
            .into_iter()
            .map(|(id, started, finished, trigger, status, location, size_bytes, databases, error)| BackupRun {
                id,
                started_at: ms(started),
                finished_at: finished.map(ms),
                trigger,
                status,
                location,
                size_bytes,
                databases,
                error,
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
    })
}

/// PUT /api/v1/admin/backup
pub async fn save(State(s): State<AppState>, user: CurrentUser, Json(req): Json<BackupSettingsUpdate>) -> ApiResult<Json<ActionResult>> {
    require_admin(&user)?;
    let x = validated(&s.db, &req).await?;
    sqlx::query(
        "INSERT INTO backup_settings (id, enabled, endpoint, region, bucket, prefix, access_key, secret_key, path_style, time_minute, timezone, keep_last, updated_by, updated_at)
         VALUES (true, $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, now())
         ON CONFLICT (id) DO UPDATE SET enabled = EXCLUDED.enabled, endpoint = EXCLUDED.endpoint, region = EXCLUDED.region, bucket = EXCLUDED.bucket,
            prefix = EXCLUDED.prefix, access_key = EXCLUDED.access_key, secret_key = EXCLUDED.secret_key, path_style = EXCLUDED.path_style,
            time_minute = EXCLUDED.time_minute, timezone = EXCLUDED.timezone, keep_last = EXCLUDED.keep_last,
            updated_by = EXCLUDED.updated_by, updated_at = now()",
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
    .execute(&s.db)
    .await?;
    let detail = format!("{}/{} daily {} {}, keep {}", x.endpoint, x.bucket, hhmm(x.time_minute), if x.enabled { "on" } else { "off" }, x.keep_last);
    crate::admin::audit(&s.db, Some(user.id), None, "backup.settings_changed", None, Some(&detail), "web").await?;
    let msg = if x.enabled { format!("Backup settings saved: daily at {}", hhmm(x.time_minute)) } else { "Backup settings saved (automatic backup is off)".into() };
    Ok(Json(ActionResult { undo_token: None, message: msg }))
}

/// POST /api/v1/admin/backup/test — writes and deletes a small file with
/// the settings in the form (not yet saved).
pub async fn test(State(s): State<AppState>, user: CurrentUser, Json(req): Json<BackupSettingsUpdate>) -> ApiResult<Json<ActionResult>> {
    require_admin(&user)?;
    let x = validated(&s.db, &req).await?;
    let s3 = S3::new(x.clone());
    let key = format!("{}.poposta-write-test", folder(&x));
    let r = async {
        s3.put_small(&key, b"PoPosta backup test\n").await?;
        s3.list(&folder(&x)).await?;
        s3.delete(&key).await
    }
    .await;
    match r {
        Ok(()) => Ok(Json(ActionResult { undo_token: None, message: format!("Connected: PoPosta can write to {}/{}", x.bucket, folder(&x)) })),
        Err(e) => Err(AppError::BadRequest(format!("The S3 server said no. {e}"))),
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
        }
    }

    #[test]
    fn urls_and_schedule() {
        let s3 = S3::new(set());
        assert_eq!(s3.url("poposta/a b.sql.gz").unwrap().as_str(), "https://s3.example.com:9000/backups/poposta/a%20b.sql.gz");
        let mut v = set();
        v.path_style = false;
        assert_eq!(S3::new(v).url("x").unwrap().as_str(), "https://backups.s3.example.com:9000/x");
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
}

/// Against a real S3 server: POPOSTA_S3_TEST=endpoint,bucket,access,secret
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
        };
        let s3 = S3::new(set.clone());
        s3.put_small("poposta test/.poposta-write-test", b"hello\n").await.unwrap();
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

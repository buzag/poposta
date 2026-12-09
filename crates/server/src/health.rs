//! The server's own health checks: disk space (with a "full in N days"
//! forecast), the mail server, the outgoing queue, each domain's DNS records
//! (compared with the ones Stalwart asks for) and spam blocklists.
//!
//! Results go to `health_checks`. Admins see all of them on the diagnostics
//! page; problems that stop mail from working also carry a plain-language
//! `user_message`, shown as a banner to everyone using an affected mailbox so
//! they can call an admin.

use crate::access;
use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError};
use crate::AppState;
use axum::extract::{Path, State};
use axum::Json;
use chrono::{DateTime, Utc};
use crate::dns::{self, Resolver};
use poposta_stalwart::Stalwart;
use poposta_api_types::{ActionResult, BotScope, DiskUsage, HealthCheck, HealthNotice, HealthStatus, MailboxHealth, MailboxUsage, Role, StorageOverview};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use HealthStatus::{Fail, Note, Ok as Good, Warn};

/// Blocklists for the server's IP: (zone, test entry that must be listed).
/// Each is asked on its own nameservers (public resolvers get refused), and
/// only after its test entry answers, so "clean" really means clean.
const IP_LISTS: &[(&str, &str)] = &[
    ("zen.spamhaus.org", "2.0.0.127"),
    ("bl.spamcop.net", "2.0.0.127"),
    ("b.barracudacentral.org", "2.0.0.127"),
    ("psbl.surriel.com", "2.0.0.127"),
    ("bl.mailspike.net", "2.0.0.127"),
    ("dnsbl-1.uceprotect.net", "2.0.0.127"),
];
const DOMAIN_LISTS: &[(&str, &str)] = &[("dbl.spamhaus.org", "dbltest.com"), ("multi.uribl.com", "test.uribl.com")];

const ASK_ADMIN: &str = "Please tell your PoPosta administrator.";

static RUNNING: AtomicBool = AtomicBool::new(false);

/// Mailbox sizes by Stalwart principal id, and when they were read. Stalwart
/// keeps the counts itself, so reading them is cheap; it happens with the
/// server checks every 15 minutes, never per page view.
fn sizes() -> &'static Mutex<(HashMap<String, i64>, Option<DateTime<Utc>>)> {
    static S: OnceLock<Mutex<(HashMap<String, i64>, Option<DateTime<Utc>>)>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// Reads every mailbox's size from Stalwart into `sizes()`.
async fn read_sizes(state: &AppState) {
    match state.st.groups().await {
        Ok(groups) => {
            let mut s = sizes().lock().unwrap();
            s.0 = groups.into_iter().map(|g| (g.id, g.used_bytes)).collect();
            s.1 = Some(Utc::now());
        }
        Err(e) => tracing::warn!(error = %e, "health: could not read mailbox sizes"),
    }
}

/// Right after a restart the sizes aren't read yet: read them once now.
async fn ensure_sizes(state: &AppState) {
    if sizes().lock().unwrap().1.is_none() {
        read_sizes(state).await;
    }
}

struct Check {
    id: String,
    domain: Option<String>,
    status: HealthStatus,
    title: String,
    detail: String,
    user_message: Option<String>,
}

fn check(id: impl Into<String>, domain: Option<&str>, status: HealthStatus, title: impl Into<String>, detail: impl Into<String>) -> Check {
    Check { id: id.into(), domain: domain.map(String::from), status, title: title.into(), detail: detail.into(), user_message: None }
}

impl Check {
    /// Shown to mailbox users, but only while the check warns or fails.
    fn tell_users(mut self, text: impl Into<String>) -> Check {
        if self.status >= Warn {
            self.user_message = Some(format!("{} {ASK_ADMIN}", text.into()));
        }
        self
    }
}

pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(30)).await;
        let mut round: u64 = 0;
        loop {
            // Server every 15 minutes, DNS and blocklists every hour.
            run(&state, round % 4 == 0).await;
            round += 1;
            tokio::time::sleep(Duration::from_secs(15 * 60)).await;
        }
    });
}

async fn run(state: &AppState, with_dns: bool) {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let server = server_checks(state).await;
    save(state, "server", server).await;
    if with_dns {
        match state.st.domain_details().await {
            Ok(domains) => {
                let (dns, ips) = dns_checks(&domains).await;
                save(state, "dns", dns).await;
                let names: Vec<String> = domains.iter().filter(|d| d.enabled).map(|d| d.name.clone()).collect();
                save(state, "blocklists", blocklist_checks(&ips, &names).await).await;
            }
            Err(e) => tracing::warn!(error = %e, "health: could not read domains"),
        }
    }
    RUNNING.store(false, Ordering::SeqCst);
}

async fn save(state: &AppState, section: &str, checks: Vec<Check>) {
    let r: Result<(), sqlx::Error> = async {
        let mut tx = state.db.begin().await?;
        sqlx::query("DELETE FROM health_checks WHERE section = $1").bind(section).execute(&mut *tx).await?;
        for (i, c) in checks.iter().enumerate() {
            sqlx::query(
                "INSERT INTO health_checks (id, section, domain, status, title, detail, user_message, position)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8) ON CONFLICT (id) DO NOTHING",
            )
            .bind(format!("{section}:{}", c.id))
            .bind(section)
            .bind(&c.domain)
            .bind(c.status.as_str())
            .bind(&c.title)
            .bind(&c.detail)
            .bind(&c.user_message)
            .bind(i as i32)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await
    }
    .await;
    if let Err(e) = r {
        tracing::warn!(error = %e, section, "health: could not save results");
    }
    let bad: Vec<&str> = checks.iter().filter(|c| c.status >= Warn).map(|c| c.title.as_str()).collect();
    if !bad.is_empty() {
        tracing::warn!(section, problems = ?bad, "health checks found problems");
    }
}

// ---------------------------------------------------------------------------
// Server: mail engine, disk, queue
// ---------------------------------------------------------------------------

pub(crate) struct Disk {
    pub path: String,
    pub used: i64,
    pub avail: i64,
}

impl Disk {
    pub fn total(&self) -> i64 {
        self.used + self.avail
    }
}

/// Database folders left by the image's Postgres upgrade: `postgres-17`
/// and the like (not `postgres` itself, nor an upgrade still in progress).
fn old_postgres_dirs(data: &std::path::Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(data) else { return Vec::new() };
    let mut out: Vec<String> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let major = name.strip_prefix("postgres-")?;
            (!major.is_empty() && major.bytes().all(|b| b.is_ascii_digit())).then(|| e.path().display().to_string())
        })
        .collect();
    out.sort();
    out
}

pub(crate) fn disks() -> Vec<Disk> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for path in ["/", "/data"] {
        let Ok(c) = std::ffi::CString::new(path) else { continue };
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: c is a valid C string, st a properly sized out-parameter.
        if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
            continue;
        }
        #[allow(clippy::unnecessary_cast)]
        let (blocks, bfree, bavail, frsize, fsid) = (st.f_blocks as i64, st.f_bfree as i64, st.f_bavail as i64, st.f_frsize as i64, st.f_fsid as u64);
        if blocks == 0 || !seen.insert(fsid) {
            continue;
        }
        out.push(Disk { path: path.into(), used: (blocks - bfree) * frsize, avail: bavail * frsize });
    }
    out
}

/// Days until full at the growth rate of (up to) the last week, from the
/// samples taken every 15 minutes. None while the disk is not growing.
async fn days_left(db: &sqlx::PgPool, d: &Disk) -> Option<f64> {
    let row: Option<(DateTime<Utc>, i64)> = sqlx::query_as(
        "SELECT at, used_bytes FROM disk_samples WHERE path = $1 AND at >= now() - interval '7 days' ORDER BY at LIMIT 1",
    )
    .bind(&d.path)
    .fetch_optional(db)
    .await
    .ok()
    .flatten();
    let (at, used_then) = row?;
    let days = (Utc::now() - at).num_seconds() as f64 / 86_400.0;
    if days < 1.0 {
        return None;
    }
    let per_day = (d.used - used_then) as f64 / days;
    (per_day > 0.0).then(|| d.avail as f64 / per_day)
}

fn gb(bytes: i64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}

async fn server_checks(state: &AppState) -> Vec<Check> {
    let out = server_core(&state.db, &state.st, &state.cfg.stalwart.base_url, true).await;
    if out.iter().any(|c| c.id == "stalwart" && c.status == Good) {
        read_sizes(state).await;
    }
    out
}

/// Mail server, disks, queue and backup. `record`: keep a disk sample for
/// the forecast (the background run does; `doctor` only reads).
async fn server_core(db: &sqlx::PgPool, st: &Stalwart, stalwart_url: &str, record: bool) -> Vec<Check> {
    let mut out = Vec::new();

    let stalwart = st.domains().await;
    out.push(
        check(
            "stalwart",
            None,
            if stalwart.is_ok() { Good } else { Fail },
            "Mail server (Stalwart)",
            match &stalwart {
                Ok(_) => "answering".to_string(),
                Err(e) => format!("not answering at {stalwart_url}: {e}"),
            },
        )
        .tell_users("The mail server is not responding: new mail may not arrive and sending may fail."),
    );

    for d in disks() {
        if record {
            let _ = sqlx::query("INSERT INTO disk_samples (path, used_bytes, total_bytes) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING")
                .bind(&d.path)
                .bind(d.used)
                .bind(d.total())
                .execute(db)
                .await;
        }
        let pct = d.used as f64 * 100.0 / d.total().max(1) as f64;
        let left = days_left(db, &d).await;
        // Red when (nearly) full or full within a week; amber within a month.
        let status = if pct >= 95.0 || left.is_some_and(|l| l <= 7.0) {
            Fail
        } else if pct >= 85.0 || left.is_some_and(|l| l < 31.0) {
            Warn
        } else {
            Good
        };
        let forecast = left.map(|l| format!(", full in about {:.0} days at the current rate", l.max(0.0))).unwrap_or_default();
        out.push(
            check(
                format!("disk:{}", d.path),
                None,
                status,
                format!("Disk space ({})", d.path),
                format!("{pct:.0}% used, {} free of {}{forecast}", gb(d.avail), gb(d.total())),
            )
            .tell_users(match left {
                Some(l) if l < 31.0 => format!("The server is running out of storage space ({pct:.0}% full, about {:.0} days left). When it is full, mail can no longer be received.", l.max(0.0)),
                _ => format!("The server is running out of storage space ({pct:.0}% full). When it is full, mail can no longer be received."),
            }),
        );
    }
    if record {
        let _ = sqlx::query("DELETE FROM disk_samples WHERE at < now() - interval '35 days'").execute(db).await;
    }
    // The Docker image keeps the old database after a Postgres major upgrade
    // (/data/postgres-17) so the admin can go back; it doubles the space used.
    for dir in old_postgres_dirs(std::path::Path::new("/data")) {
        out.push(check(
            format!("old-postgres:{dir}"),
            None,
            Note,
            "Old database copy",
            format!("{dir} is the database from before the Postgres upgrade, kept for going back to the previous PoPosta image. Once everything works, delete it: docker exec <container> rm -rf {dir}"),
        ));
    }

    if stalwart.is_ok() {
        out.push(queue_check(st).await);
    }
    out.push(match crate::backup::health(db).await {
        Some((true, d)) => check("backup", None, Good, "Backup", d),
        Some((false, d)) if d.starts_with("automatic backup is off") => check("backup", None, Note, "Backup", d),
        Some((false, d)) => check("backup", None, Warn, "Backup", d),
        None => check("backup", None, Note, "Backup", "no automatic backup: set one up in Admin → Backup"),
    });
    out
}

/// Outgoing mail that has waited in the queue for over an hour. Stalwart's
/// own DMARC and TLS reports are left out of the warning: it sends them an
/// hour or two after queueing them on purpose, every night.
async fn queue_check(st: &Stalwart) -> Check {
    let msgs: Result<Vec<serde_json::Value>, String> = async {
        let aid = st.admin_account_id().await.map_err(|e| e.to_string())?;
        let r = st
            .admin(vec![
                json!(["x:QueuedMessage/query", {"accountId": aid}, "0"]),
                json!(["x:QueuedMessage/get", {
                    "accountId": aid,
                    "#ids": {"resultOf": "0", "name": "x:QueuedMessage/query", "path": "/ids"},
                    "properties": ["createdAt", "flags", "recipients"],
                }, "1"]),
            ])
            .await
            .map_err(|e| e.to_string())?;
        let body = r.get("1").map_err(|e| e.to_string())?;
        Ok(body["list"].as_array().cloned().unwrap_or_default())
    }
    .await;
    match msgs {
        Ok(m) => queue_summary(&m.iter().map(QueuedMsg::from_json).collect::<Vec<_>>(), Utc::now()),
        Err(e) => check("queue", None, Note, "Outgoing mail queue", format!("could not read: {e}")),
    }
}

/// What the queue check needs to know about one queued message.
#[derive(Debug, Clone, PartialEq)]
struct QueuedMsg {
    created: Option<DateTime<Utc>>,
    /// A report Stalwart sends by itself (DMARC, TLS), not mail from a user.
    report: bool,
    to: Vec<String>,
    /// The last delivery error, if delivery was tried and failed.
    error: Option<String>,
}

impl QueuedMsg {
    fn from_json(m: &serde_json::Value) -> QueuedMsg {
        let rcpts = m["recipients"].as_object();
        let report = m["flags"]["report"].as_bool().unwrap_or(false)
            || rcpts.is_some_and(|r| !r.is_empty() && r.values().all(|v| v["queueName"] == "report"));
        let to = rcpts.map(|r| r.keys().cloned().collect()).unwrap_or_default();
        let error = rcpts.and_then(|r| {
            r.values().find_map(|v| {
                let st = &v["status"];
                if !matches!(st["@type"].as_str(), Some("TemporaryFailure" | "PermanentFailure")) {
                    return None;
                }
                let text = |k: &str| st[k].as_str().map(str::trim).filter(|s| !s.is_empty());
                let code = st["responseCode"].as_u64().map(|c| format!("{c} ")).unwrap_or_default();
                let msg = text("responseMessage").or(text("errorMessage")).unwrap_or("delivery failed");
                Some(match text("responseHostname") {
                    Some(h) => format!("{h}: {code}{msg}"),
                    None => format!("{code}{msg}"),
                })
            })
        });
        let created = m["createdAt"].as_str().and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map(|d| d.with_timezone(&Utc));
        QueuedMsg { created, report, to, error }
    }
}

/// "a@x, b@y and 3 more"
fn list_addresses(to: &[String]) -> String {
    let mut all: Vec<&str> = to.iter().map(String::as_str).collect();
    all.sort();
    all.dedup();
    const SHOW: usize = 3;
    if all.len() <= SHOW {
        all.join(", ")
    } else {
        format!("{} and {} more", all[..SHOW].join(", "), all.len() - SHOW)
    }
}

fn queue_summary(msgs: &[QueuedMsg], now: DateTime<Utc>) -> Check {
    let (reports, mail): (Vec<&QueuedMsg>, Vec<&QueuedMsg>) = msgs.iter().partition(|m| m.report);
    let oldest = mail.iter().filter_map(|m| m.created).min();
    let hours = oldest.map(|o| (now - o).num_minutes().max(0) as f64 / 60.0).unwrap_or(0.0);
    // Too old, or too many: a small team's queue is normally empty.
    let status = if hours >= 6.0 || mail.len() >= 100 {
        Fail
    } else if hours >= 1.0 || mail.len() >= 20 {
        Warn
    } else {
        Good
    };
    let mut parts = Vec::new();
    if !mail.is_empty() {
        let count = if mail.len() == 1 { "1 message".to_string() } else { format!("{} messages", mail.len()) };
        let minutes = (hours * 60.0).round() as i64;
        let age = match minutes {
            0 => String::new(),
            1 => ", the oldest for 1 minute".to_string(),
            m if m < 60 => format!(", the oldest for {m} minutes"),
            _ => format!(", the oldest for {hours:.1} hours"),
        };
        let to: Vec<String> = mail.iter().flat_map(|m| m.to.iter().cloned()).collect();
        let mut s = format!("{count} waiting to be delivered{age}, to {}", list_addresses(&to));
        if let Some(e) = mail.iter().filter(|m| m.error.is_some()).min_by_key(|m| m.created).and_then(|m| m.error.as_ref()) {
            s.push_str(&format!(". Last error: {e}"));
        }
        parts.push(s);
    }
    if !reports.is_empty() {
        let count = if reports.len() == 1 { "1 automatic report".to_string() } else { format!("{} automatic reports", reports.len()) };
        let to: Vec<String> = reports.iter().flat_map(|m| m.to.iter().cloned()).collect();
        parts.push(format!("{count} (DMARC/TLS) to {}, sent by the mail server on its own schedule", list_addresses(&to)));
    }
    let detail = if parts.is_empty() { "empty".to_string() } else { parts.join(". ") };
    let tell = if hours >= 1.0 {
        "Some mail sent from here has been waiting over an hour to be delivered to its recipients."
    } else {
        "Unusually much outgoing mail is waiting to be delivered."
    };
    check("queue", None, status, "Outgoing mail queue", detail).tell_users(tell)
}

// ---------------------------------------------------------------------------
// DNS
// ---------------------------------------------------------------------------

pub(crate) fn resolver() -> Option<&'static Resolver> {
    static R: OnceLock<Option<Resolver>> = OnceLock::new();
    // Always ask afresh: a fixed record should show as fixed on the next run.
    R.get_or_init(|| dns::system(true, Duration::from_secs(5))).as_ref()
}

/// The records in Stalwart's zone file: (name without the final dot, type, value).
/// TXT values are the quoted parts joined.
pub fn parse_zone(zone: &str) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut lines = zone.lines();
    while let Some(line) = lines.next() {
        let mut line = line.trim().to_string();
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        if line.ends_with('(') {
            for more in lines.by_ref() {
                line.push(' ');
                line.push_str(more.trim());
                if more.trim().ends_with(')') {
                    break;
                }
            }
        }
        let mut parts = line.split_whitespace();
        let (Some(name), Some(_class), Some(rtype)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let rest: Vec<&str> = parts.collect();
        let rest = rest.join(" ");
        let value = if rtype == "TXT" { quoted(&rest) } else { rest.trim().to_string() };
        out.push((name.trim_end_matches('.').to_lowercase(), rtype.to_string(), value));
    }
    out
}

fn quoted(s: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    let mut escaped = false;
    for c in s.chars() {
        match (inside, escaped, c) {
            (true, true, _) => {
                out.push(c);
                escaped = false;
            }
            (true, false, '\\') => escaped = true,
            (_, false, '"') => inside = !inside,
            (true, false, _) => out.push(c),
            _ => {}
        }
    }
    out
}

async fn txt(name: &str) -> Result<Vec<String>, String> {
    let r = resolver().ok_or("no DNS resolver")?;
    dns::txt(r, name).await
}

fn tag<'a>(record: &'a str, name: &str) -> Option<&'a str> {
    record.split(';').map(str::trim).find_map(|t| t.split_once('=').filter(|(k, _)| k.trim().eq_ignore_ascii_case(name)).map(|(_, v)| v.trim()))
}

fn short(s: &str) -> String {
    if s.chars().count() > 90 {
        format!("{}…", s.chars().take(90).collect::<String>())
    } else {
        s.to_string()
    }
}

/// Checks every domain's records; also returns the mail hosts' IPs.
async fn dns_checks(domains: &[poposta_stalwart::DomainDetails]) -> (Vec<Check>, Vec<IpAddr>) {
    let mut out = Vec::new();
    let mut ips: Vec<IpAddr> = Vec::new();
    let mut hosts: Vec<String> = Vec::new();
    let Some(r) = resolver() else {
        out.push(check("resolver", None, Warn, "DNS checks", "no DNS resolver configured on the server"));
        return (out, ips);
    };
    for d in domains.iter().filter(|d| d.enabled) {
        let dom = d.name.to_lowercase();
        let dm = Some(dom.as_str());
        let zone = parse_zone(&d.dns_zone);
        let want = |name: &str, rtype: &str| -> Vec<String> {
            zone.iter().filter(|(n, t, _)| n == name && t == rtype).map(|(_, _, v)| v.clone()).collect()
        };

        // MX: mail for the domain must reach this server.
        let want_mx: Vec<String> = want(&dom, "MX")
            .iter()
            .filter_map(|v| v.split_whitespace().last().map(|h| h.trim_end_matches('.').to_lowercase()))
            .collect();
        let live_mx = dns::mx(r, &dom).await;
        match live_mx {
            Err(e) => out.push(check(format!("mx:{dom}"), dm, Note, "MX record", format!("could not look up: {e}"))),
            Ok(live) => {
                let ok = !want_mx.is_empty() && live.iter().any(|h| want_mx.contains(h));
                let detail = if live.is_empty() {
                    format!("none published; should point to {}", want_mx.join(", "))
                } else if ok {
                    live.join(", ")
                } else {
                    format!("points to {}, should point to {}", live.join(", "), want_mx.join(", "))
                };
                out.push(
                    check(format!("mx:{dom}"), dm, if ok { Good } else { Fail }, "MX record", detail)
                        .tell_users(format!("Mail sent to @{dom} addresses may not arrive here: the domain's DNS (MX record) does not point to this server.")),
                );
            }
        }
        for h in &want_mx {
            if !hosts.contains(h) {
                hosts.push(h.clone());
            }
        }

        // SPF for the domain, and for the mail host (used in HELO).
        let spam_risk = format!("Mail sent from @{dom} addresses may be rejected or land in spam.");
        match txt(&dom).await {
            Err(e) => out.push(check(format!("spf:{dom}"), dm, Note, "SPF", format!("could not look up: {e}"))),
            Ok(all) => {
                let live: Vec<&String> = all.iter().filter(|t| t.to_lowercase().starts_with("v=spf1")).collect();
                let expected = want(&dom, "TXT").into_iter().find(|t| t.to_lowercase().starts_with("v=spf1"));
                let (status, detail) = match live.len() {
                    0 => (Fail, format!("none published; Stalwart suggests {}", expected.clone().unwrap_or_default())),
                    1 if Some(live[0]) == expected.as_ref() => (Good, live[0].clone()),
                    1 if live[0].trim_end().ends_with("all") => (Note, format!("{} (Stalwart suggests {})", live[0], expected.clone().unwrap_or_default())),
                    1 => (Warn, format!("{} has no \"all\" at the end", live[0])),
                    n => (Fail, format!("{n} SPF records published; there must be exactly one")),
                };
                out.push(check(format!("spf:{dom}"), dm, status, "SPF", detail).tell_users(spam_risk.clone()));
            }
        }
        for (name, _, value) in zone.iter().filter(|(n, t, v)| t == "TXT" && n != &dom && !n.starts_with('_') && v.to_lowercase().starts_with("v=spf1")) {
            let live = txt(name).await.unwrap_or_default();
            let found = live.iter().any(|t| t.to_lowercase().starts_with("v=spf1"));
            out.push(check(
                format!("spf:{name}"),
                dm,
                if found { Good } else { Note },
                format!("SPF for {name} (HELO)"),
                if found { live.into_iter().find(|t| t.to_lowercase().starts_with("v=spf1")).unwrap_or_default() } else { format!("none; Stalwart suggests {value}") },
            ));
        }

        // DKIM: every key Stalwart signs with must be published as is.
        for (name, _, value) in zone.iter().filter(|(n, t, _)| t == "TXT" && n.ends_with(&format!("._domainkey.{dom}"))) {
            let selector = name.split("._domainkey.").next().unwrap_or(name);
            let want_key = tag(value, "p").unwrap_or("");
            let live = txt(name).await;
            let (status, detail) = match &live {
                Err(e) => (Note, format!("could not look up: {e}")),
                Ok(l) => {
                    let joined = l.join("");
                    match tag(&joined, "p") {
                        _ if l.is_empty() => (Fail, "not published".to_string()),
                        Some(k) if !k.is_empty() && k == want_key => (Good, format!("published, {} key", tag(&joined, "k").unwrap_or("rsa"))),
                        Some("") | None => (Fail, "published without a key (p= is empty)".to_string()),
                        Some(_) => (Fail, "a different key is published than the one Stalwart signs with".to_string()),
                    }
                }
            };
            out.push(
                check(format!("dkim:{name}"), dm, status, format!("DKIM {selector}"), detail)
                    .tell_users(format!("Mail sent from @{dom} addresses carries a signature receivers cannot check (DKIM), so it may land in spam.")),
            );
        }

        // DMARC, TLS reporting, MTA-STS.
        match txt(&format!("_dmarc.{dom}")).await {
            Err(e) => out.push(check(format!("dmarc:{dom}"), dm, Note, "DMARC", format!("could not look up: {e}"))),
            Ok(all) => {
                let live: Vec<&String> = all.iter().filter(|t| t.to_lowercase().starts_with("v=dmarc1")).collect();
                match live.len() {
                    0 => out.push(check(format!("dmarc:{dom}"), dm, Warn, "DMARC", "none published: Gmail and Yahoo expect one")),
                    1 => {
                        let p = tag(live[0], "p").unwrap_or("").to_lowercase();
                        out.push(check(format!("dmarc:{dom}"), dm, if p == "none" { Note } else { Good }, "DMARC", live[0].clone()));
                        if tag(live[0], "rua").is_none() {
                            out.push(check(format!("dmarc-rua:{dom}"), dm, Note, "DMARC reports", "no rua= address: nobody sends you reports about mail sent in your name"));
                        }
                    }
                    n => out.push(check(format!("dmarc:{dom}"), dm, Fail, "DMARC", format!("{n} records published; there must be exactly one")).tell_users(spam_risk.clone())),
                }
            }
        }
        for (prefix, title, why) in [
            ("_smtp._tls", "TLS reporting", "you won't hear about failed encrypted delivery"),
            ("_mta-sts", "MTA-STS", "senders may deliver without encryption (needs a trusted certificate)"),
        ] {
            let name = format!("{prefix}.{dom}");
            if want(&name, "TXT").is_empty() {
                continue;
            }
            let live = txt(&name).await.unwrap_or_default();
            out.push(check(
                format!("{prefix}:{dom}"),
                dm,
                if live.is_empty() { Note } else { Good },
                title,
                live.first().map(|v| short(v)).unwrap_or_else(|| format!("not set: {why}")),
            ));
        }
    }

    // Reverse DNS of the mail hosts (server-wide: it affects every domain).
    for host in &hosts {
        let addrs = public_addresses(host).await;
        if addrs.is_empty() {
            out.push(check(format!("a:{host}"), None, Fail, format!("Address of {host}"), "no A/AAAA record").tell_users("Mail cannot reach this server: its address is missing from DNS."));
        }
        for ip in addrs {
            if !ips.contains(&ip) {
                ips.push(ip);
            }
            let names = dns::ptr(r, ip).await;
            let ok = names.iter().any(|n| n == host);
            out.push(
                check(
                    format!("ptr:{ip}"),
                    None,
                    if ok { Good } else { Fail },
                    format!("Reverse DNS (PTR) of {ip}"),
                    if names.is_empty() { format!("none; should be {host}") } else if ok { names.join(", ") } else { format!("{}, should be {host}", names.join(", ")) },
                )
                .tell_users("Mail sent from this server may be rejected: its reverse DNS (PTR) does not match its name."),
            );
        }
    }
    (out, ips)
}

/// The addresses the internet sees for `host`, asked of its own zone's
/// nameservers: with private web mode the VPN's split DNS often points the
/// name at the VPN address, also for this server, and that is not where
/// mail and Let's Encrypt arrive. Falls back to the system resolver when
/// those nameservers don't answer with addresses (a CNAME into another zone).
pub(crate) async fn public_addresses(host: &str) -> Vec<IpAddr> {
    if let Some(r) = authoritative(host).await {
        let ips = dns::ips(&r, host).await;
        if !ips.is_empty() {
            return ips;
        }
    }
    match resolver() {
        Some(r) => dns::ips(r, host).await,
        None => vec![],
    }
}

// ---------------------------------------------------------------------------
// Blocklists
// ---------------------------------------------------------------------------

/// A resolver that asks the nameservers of the zone `name` is in, walking
/// up until a zone has NS records (some blocklists are served by their
/// parent domain's: bl.spamcop.net by spamcop.net).
async fn authoritative(name: &str) -> Option<Resolver> {
    let r = resolver()?;
    let mut name = name.to_string();
    let ns = loop {
        if let Some(ns) = dns::ns(r, &name).await.ok().filter(|ns| !ns.is_empty()) {
            break ns;
        }
        match name.split_once('.') {
            Some((_, parent)) if parent.contains('.') => name = parent.to_string(),
            _ => return None,
        }
    };
    let mut ips: Vec<IpAddr> = Vec::new();
    for n in ns.iter().take(3) {
        if let Ok(a) = dns::a(r, n).await {
            ips.extend(a.into_iter().map(IpAddr::V4));
        }
    }
    if ips.is_empty() {
        return None;
    }
    dns::servers(&ips, Duration::from_secs(3))
}

/// Listed (Some(codes)), not listed (Some(empty)) or no answer (None).
/// 127.255.255.x (Spamhaus) and 127.0.0.1 (URIBL) mean "query refused".
async fn query_list(r: &Resolver, name: &str) -> Option<Vec<String>> {
    match dns::a(r, name).await {
        Ok(l) => {
            let codes: Vec<String> = l.iter().map(|a| a.to_string()).collect();
            if codes.iter().any(|c| c.starts_with("127.255.") || c == "127.0.0.1") {
                return None;
            }
            Some(codes.into_iter().filter(|c| c.starts_with("127.")).collect())
        }
        Err(_) => None,
    }
}

/// The list's own nameservers if they answer its test entry, else the
/// system resolver if that does (lists that refuse public resolvers answer
/// it with a "refused" code, which `query_list` treats as no answer).
async fn verified_resolver(zone: &str, test: &str) -> Option<Resolver> {
    let works = |r: Resolver| async move {
        let ok = query_list(&r, &format!("{test}.{zone}")).await.is_some_and(|c| !c.is_empty());
        ok.then_some(r)
    };
    if let Some(own) = authoritative(zone).await {
        if let Some(r) = works(own).await {
            return Some(r);
        }
    }
    works(resolver()?.clone()).await
}

async fn blocklist_checks(ips: &[IpAddr], domains: &[String]) -> Vec<Check> {
    let mut out = Vec::new();
    let mut subjects: Vec<(&[(&str, &str)], String, String, Option<String>)> = Vec::new();
    for ip in ips {
        if let IpAddr::V4(v4) = ip {
            let o = v4.octets();
            subjects.push((IP_LISTS, format!("{}.{}.{}.{}", o[3], o[2], o[1], o[0]), ip.to_string(), None));
        }
    }
    for d in domains {
        subjects.push((DOMAIN_LISTS, d.clone(), d.clone(), Some(d.clone())));
    }
    // Per list: a resolver that answered the list's test entry, or None.
    let mut cache: HashMap<&str, Option<Resolver>> = HashMap::new();
    for (lists, query, shown, domain) in subjects {
        for (zone, test) in lists {
            if !cache.contains_key(zone) {
                cache.insert(zone, verified_resolver(zone, test).await);
            }
            let id = format!("{zone}:{shown}");
            let Some(r) = cache.get(zone).and_then(|r| r.as_ref()) else {
                out.push(check(id, domain.as_deref(), Note, format!("{zone}: {shown}"), "not checked: the list did not answer its test entry"));
                continue;
            };
            let (status, detail) = match query_list(r, &format!("{query}.{zone}")).await {
                None => (Note, "no answer".to_string()),
                Some(c) if c.is_empty() => (Good, "not listed".to_string()),
                Some(c) => (Fail, format!("LISTED ({})", c.join(", "))),
            };
            let what = if domain.is_some() { format!("The domain {shown}") } else { format!("This server's address ({shown})") };
            out.push(
                check(id, domain.as_deref(), status, format!("{zone}: {shown}"), detail)
                    .tell_users(format!("{what} is on the {zone} spam blocklist. Mail you send may be rejected or land in spam.")),
            );
        }
    }
    out
}

// ---------------------------------------------------------------------------
// poposta-server doctor
// ---------------------------------------------------------------------------

/// One result of [`fresh`].
pub(crate) struct Finding {
    pub section: &'static str,
    pub id: String,
    pub domain: Option<String>,
    pub status: HealthStatus,
    pub title: String,
    pub detail: String,
}

fn finding(section: &'static str, c: Check) -> Finding {
    Finding { section, id: c.id, domain: c.domain, status: c.status, title: c.title, detail: c.detail }
}

/// The health checks, run now and stored nowhere: mail server, disks, queue
/// and backup, and with `with_dns` every domain's DNS records and the
/// blocklists.
pub(crate) async fn fresh(db: &sqlx::PgPool, st: &Stalwart, stalwart_url: &str, with_dns: bool) -> Vec<Finding> {
    let mut out: Vec<Finding> = server_core(db, st, stalwart_url, false).await.into_iter().map(|c| finding("server", c)).collect();
    if with_dns {
        match st.domain_details().await {
            Ok(domains) => {
                let (dns, ips) = dns_checks(&domains).await;
                out.extend(dns.into_iter().map(|c| finding("dns", c)));
                let names: Vec<String> = domains.iter().filter(|d| d.enabled).map(|d| d.name.clone()).collect();
                out.extend(blocklist_checks(&ips, &names).await.into_iter().map(|c| finding("blocklists", c)));
            }
            Err(e) => out.push(finding("dns", check("domains", None, Fail, "Domains", format!("could not read the domains from the mail server: {e}")))),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// API
// ---------------------------------------------------------------------------

type CheckRow = (String, String, Option<String>, String, String, String, Option<String>, DateTime<Utc>);

fn to_check(r: CheckRow) -> HealthCheck {
    HealthCheck {
        id: r.0,
        section: r.1,
        domain: r.2,
        status: HealthStatus::parse(&r.3),
        title: r.4,
        detail: r.5,
        user_message: r.6,
        checked_at: r.7.timestamp_millis(),
    }
}

/// GET /api/v1/health — problems that affect my mailboxes, in plain words.
pub async fn notices(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<Vec<HealthNotice>>> {
    let domains: Vec<String> = access::my_inboxes(&s.db, user.id).await?.into_iter().map(|(i, _)| i.domain.to_lowercase()).collect();
    if domains.is_empty() {
        return Ok(Json(vec![]));
    }
    let rows: Vec<CheckRow> = sqlx::query_as(
        "SELECT id, section, domain, status, title, detail, user_message, checked_at FROM health_checks
         WHERE user_message IS NOT NULL AND status IN ('warn', 'fail') AND (domain IS NULL OR domain = ANY($1))
         ORDER BY status = 'fail' DESC, section, position",
    )
    .bind(&domains)
    .fetch_all(&s.db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(to_check)
            .map(|c| hide_server_detail(c, user.may(BotScope::Health)))
            .map(|c| HealthNotice {
                details: format!(
                    "PoPosta health check {} — {}: {} (checked {} UTC, server {})",
                    c.status.as_str().to_uppercase(),
                    c.title,
                    c.detail,
                    DateTime::from_timestamp_millis(c.checked_at).map(|t| t.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default(),
                    s.cfg.public_url
                ),
                id: c.id,
                status: c.status,
                message: c.user_message.unwrap_or_default(),
            })
            .collect(),
    ))
}

/// Server-wide checks (no domain) can name other mailboxes' mail, such as
/// the recipients of queued messages: their details are for admins only.
fn hide_server_detail(mut c: HealthCheck, full: bool) -> HealthCheck {
    if !full && c.domain.is_none() {
        c.detail = c.user_message.clone().unwrap_or_else(|| "Details are visible to PoPosta admins.".into());
    }
    c
}

/// Notes are fine for mailbox users: only warnings and problems count.
fn user_status(st: HealthStatus) -> HealthStatus {
    if st == Note {
        Good
    } else {
        st
    }
}

async fn all_checks(db: &sqlx::PgPool) -> ApiResult<Vec<HealthCheck>> {
    let rows: Vec<CheckRow> = sqlx::query_as(
        "SELECT id, section, domain, status, title, detail, user_message, checked_at FROM health_checks
         ORDER BY CASE section WHEN 'server' THEN 0 WHEN 'blocklists' THEN 1 ELSE 2 END, domain NULLS FIRST, position",
    )
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(to_check).collect())
}

/// The checks that concern a mailbox on `domain`: server-wide ones and the domain's own.
fn concerning<'a>(checks: &'a [HealthCheck], domain: &str) -> impl Iterator<Item = &'a HealthCheck> + 'a {
    let d = domain.to_lowercase();
    checks.iter().filter(move |c| c.domain.as_deref().is_none_or(|x| x == d))
}

fn mailbox_status(checks: &[HealthCheck], domain: &str) -> HealthStatus {
    concerning(checks, domain).map(|c| user_status(c.status)).max().unwrap_or(Good)
}

async fn disk_usage_now(db: &sqlx::PgPool) -> Vec<DiskUsage> {
    let mut out = Vec::new();
    for d in disks() {
        out.push(DiskUsage { days_left: days_left(db, &d).await, path: d.path.clone(), used_bytes: d.used, total_bytes: d.total() });
    }
    out
}

/// GET /api/v1/inboxes/{inbox}/health — everything that affects one
/// mailbox: the mail server, queue and disk, the spam blocklists, and the
/// DNS records of its domain. For its members and PoPosta admins.
pub async fn mailbox(State(s): State<AppState>, user: CurrentUser, Path(inbox): Path<String>) -> ApiResult<Json<MailboxHealth>> {
    let inbox = if user.may(BotScope::Health) {
        access::inbox(&s.db, &inbox).await?
    } else {
        access::require(&s.db, &user, &inbox, Role::Viewer).await?.0
    };
    let checks = all_checks(&s.db).await?;
    let full = user.may(BotScope::Health);
    let mine: Vec<HealthCheck> = concerning(&checks, &inbox.domain).cloned().map(|c| hide_server_detail(c, full)).collect();
    ensure_sizes(&s).await;
    let mailbox_bytes = sizes().lock().unwrap().0.get(&inbox.stalwart_principal_id).copied();
    Ok(Json(MailboxHealth {
        status: mailbox_status(&checks, &inbox.domain),
        checked_at: mine.iter().map(|c| c.checked_at).max(),
        // Disk space is shown as a bar from the live numbers instead.
        server: mine.iter().filter(|c| c.section == "server" && !c.id.starts_with("server:disk:")).cloned().collect(),
        blocklists: mine.iter().filter(|c| c.section == "blocklists").cloned().collect(),
        dns: mine.iter().filter(|c| c.section == "dns").cloned().collect(),
        disks: disk_usage_now(&s.db).await,
        mailbox_bytes,
        address: inbox.address,
        display_name: inbox.display_name,
        domain: inbox.domain,
        can_run: user.may(BotScope::Health),
    }))
}

/// GET /api/v1/admin/storage — the disk, and each mailbox's size and
/// health. PoPosta admins see every mailbox, Managers their own.
pub async fn storage(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<StorageOverview>> {
    let everything = user.may(BotScope::Health) || user.may(BotScope::Mailboxes);
    let inboxes: Vec<access::InboxRow> = if everything {
        access::all_inboxes(&s.db).await?
    } else {
        access::my_inboxes(&s.db, user.id).await?.into_iter().filter(|(_, r)| *r >= Role::Manager).map(|(i, _)| i).collect()
    };
    if inboxes.is_empty() && !everything {
        return Err(AppError::Forbidden("Managers and PoPosta admins only".into()));
    }
    let checks = all_checks(&s.db).await?;
    ensure_sizes(&s).await;
    let (sz, measured) = { let g = sizes().lock().unwrap(); (g.0.clone(), g.1) };
    Ok(Json(StorageOverview {
        disks: disk_usage_now(&s.db).await,
        mailboxes: inboxes
            .into_iter()
            .map(|i| MailboxUsage {
                bytes: sz.get(&i.stalwart_principal_id).copied(),
                status: mailbox_status(&checks, &i.domain),
                inbox_id: i.id.to_string(),
                slug: i.slug,
            })
            .collect(),
        measured_at: measured.map(|t| t.timestamp_millis()),
    }))
}

/// POST /api/v1/admin/diagnostics/run — check everything now.
pub async fn run_now(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<ActionResult>> {
    if !user.may(BotScope::Health) {
        return Err(AppError::Forbidden("PoPosta admins only".into()));
    }
    if RUNNING.load(Ordering::SeqCst) {
        return Ok(Json(ActionResult { undo_token: None, message: "Checks are already running".into() }));
    }
    let state = s.clone();
    tokio::spawn(async move { run(&state, true).await });
    Ok(Json(ActionResult { undo_token: None, message: "Running all checks: this takes up to a minute".into() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_postgres_folders() {
        let d = std::env::temp_dir().join(format!("poposta-oldpg-{}", std::process::id()));
        for name in ["postgres", "postgres-17", "postgres-18.upgrading", "postgres-upgrade-failed", "acme"] {
            std::fs::create_dir_all(d.join(name)).unwrap();
        }
        std::fs::write(d.join("postgres-16"), "a file, not a folder").unwrap();
        assert_eq!(old_postgres_dirs(&d), vec![d.join("postgres-17").display().to_string()]);
        assert!(old_postgres_dirs(&d.join("missing")).is_empty());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn zone_file() {
        let z = r#"v1-rsa._domainkey.example.com. IN TXT (
    "v=DKIM1; k=rsa; h=sha256; p=MIIBIjAN"
    "BgkqhkiG9w0B"
)
mail.example.com. IN TXT "v=spf1 a -all"
example.com. IN MX 10 mail.example.com.
_dmarc.example.com. IN TXT "v=DMARC1; p=reject; rua=mailto:postmaster@example.com"
"#;
        let r = parse_zone(z);
        assert_eq!(r[0], ("v1-rsa._domainkey.example.com".into(), "TXT".into(), "v=DKIM1; k=rsa; h=sha256; p=MIIBIjANBgkqhkiG9w0B".into()));
        assert_eq!(r[2], ("example.com".into(), "MX".into(), "10 mail.example.com.".into()));
        assert_eq!(tag(&r[0].2, "p"), Some("MIIBIjANBgkqhkiG9w0B"));
        assert_eq!(tag(&r[3].2, "rua"), Some("mailto:postmaster@example.com"));
    }

    #[test]
    fn queue_leaves_out_reports() {
        let now = DateTime::parse_from_rfc3339("2026-12-06T03:00:00Z").unwrap().with_timezone(&Utc);
        let report = QueuedMsg::from_json(&json!({
            "createdAt": "2026-12-06T00:09:35Z",
            "flags": {"report": true},
            "recipients": {"mailauth-reports@google.com": {"queueName": "report", "status": {"@type": "Scheduled"}}},
        }));
        assert!(report.report);
        let c = queue_summary(&[report.clone()], now);
        assert_eq!(c.status, Good);
        assert_eq!(c.user_message, None);
        assert_eq!(c.detail, "1 automatic report (DMARC/TLS) to mailauth-reports@google.com, sent by the mail server on its own schedule");

        let stuck = QueuedMsg::from_json(&json!({
            "createdAt": "2026-12-06T01:30:00Z",
            "flags": {},
            "recipients": {"bob@example.org": {"queueName": "remote", "status": {
                "@type": "TemporaryFailure", "responseHostname": "mx.example.org", "responseCode": 451, "responseMessage": "4.7.1 Try again later"
            }}},
        }));
        assert!(!stuck.report);
        let c = queue_summary(&[report, stuck], now);
        assert_eq!(c.status, Warn);
        assert!(c.user_message.is_some());
        assert!(c.detail.starts_with("1 message waiting to be delivered, the oldest for 1.5 hours, to bob@example.org. Last error: mx.example.org: 451 4.7.1 Try again later. 1 automatic report"), "{}", c.detail);

        assert_eq!(queue_summary(&[], now).detail, "empty");
        let many: Vec<String> = ["d@x", "a@x", "c@x", "b@x", "a@x"].iter().map(|s| s.to_string()).collect();
        assert_eq!(list_addresses(&many), "a@x, b@x, c@x and 1 more");
    }
}

//! Pictures of outside senders and whether a sender is verified.
//!
//! * Verification comes from the Authentication-Results header our own MTA
//!   (Stalwart) puts on top of every incoming message: DMARC pass for the
//!   domain in From means the mail really comes from that domain.
//! * A brand logo (BIMI) is shown only for such verified mail, and only when
//!   the domain enforces DMARC (quarantine / reject), as BIMI requires.
//! * Otherwise the sender's Gravatar, if they have one.
//!
//! The server fetches and caches both, so a reader's browser never contacts
//! Gravatar or the brand (which would tell them the mail was read).

use crate::error::{ApiResult, AppError};
use crate::{access, AppState};
use axum::extract::{Path, State};
use axum::http::{header, HeaderValue};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock, RwLock};
use tokio::sync::Semaphore;

/// Found pictures are re-checked after two weeks, misses after three days.
const KEEP_FOUND_DAYS: i64 = 14;
const KEEP_MISS_DAYS: i64 = 3;
const MAX_LOGO: usize = 64 * 1024;
const MAX_PHOTO: usize = 256 * 1024;

/// What we know about one key: whether there is a picture, and when it was
/// last checked (also the cache-busting version in its URL).
#[derive(Clone, Copy)]
struct Known {
    found: bool,
    checked: DateTime<Utc>,
}

fn known() -> &'static RwLock<HashMap<String, Known>> {
    static K: OnceLock<RwLock<HashMap<String, Known>>> = OnceLock::new();
    K.get_or_init(Default::default)
}
fn pending() -> &'static Mutex<HashSet<String>> {
    static P: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    P.get_or_init(Default::default)
}
fn db() -> &'static OnceLock<PgPool> {
    static D: OnceLock<PgPool> = OnceLock::new();
    &D
}
fn limiter() -> &'static Semaphore {
    static S: OnceLock<Semaphore> = OnceLock::new();
    S.get_or_init(|| Semaphore::new(4))
}

/// Loads the cache index and fills in verification for mail indexed before
/// it was recorded.
pub fn spawn(state: AppState) {
    let _ = db().set(state.db.clone());
    tokio::spawn(async move {
        match sqlx::query_as::<_, (String, bool, DateTime<Utc>)>("SELECT key, image IS NOT NULL, checked_at FROM sender_avatars")
            .fetch_all(&state.db)
            .await
        {
            Ok(rows) => {
                if let Ok(mut k) = known().write() {
                    for (key, found, checked) in rows {
                        k.insert(key, Known { found, checked });
                    }
                }
            }
            Err(e) => tracing::warn!(error = %e, "could not load sender pictures"),
        }
        if let Err(e) = backfill_auth(&state).await {
            tracing::warn!(error = %e, "sender verification backfill failed");
        }
    });
}

/// Reads our MTA's verdict from the topmost Authentication-Results header.
/// `headers` is JMAP's `header:Authentication-Results:asText:all` (in
/// message order, so ours — prepended on arrival — comes first).
pub fn auth_from_headers(headers: &Value, from_email: &str) -> String {
    let first = headers.as_array().and_then(|a| a.first()).and_then(|v| v.as_str()).unwrap_or("");
    parse_auth(first, from_email)
}

pub fn parse_auth(ar: &str, from_email: &str) -> String {
    let from_domain = from_email.rsplit_once('@').map(|(_, d)| d.trim().to_lowercase()).unwrap_or_default();
    // The first part is the server that checked (authserv-id).
    for part in ar.split(';').skip(1) {
        let part = part.trim();
        let Some(rest) = part.strip_prefix("dmarc=") else { continue };
        let result = rest.split_whitespace().next().unwrap_or("").to_lowercase();
        let prop = |name: &str| {
            part.split_whitespace()
                .find_map(|t| t.strip_prefix(name))
                .map(|v| v.trim_matches(|c| c == '"' || c == ';').to_lowercase())
        };
        return match result.as_str() {
            "pass" if !from_domain.is_empty() && prop("header.from=").as_deref() == Some(from_domain.as_str()) => {
                format!("pass:{}", prop("policy.dmarc=").unwrap_or_else(|| "none".into()))
            }
            "fail" => "fail".into(),
            _ => "none".into(),
        };
    }
    "none".into()
}

/// The sender's picture URL (if one is known) and whether it is a verified
/// brand logo. Unknown or stale entries are looked up in the background and
/// show up on a later load.
pub fn resolve(from_email: &str, auth: Option<&str>) -> (Option<String>, bool) {
    let email = from_email.trim().to_lowercase();
    let Some((_, domain)) = email.rsplit_once('@') else { return (None, false) };
    if domain.is_empty() {
        return (None, false);
    }
    let enforced = matches!(auth, Some("pass:quarantine") | Some("pass:reject"));
    if enforced {
        if let Some(url) = lookup(&format!("b.{domain}")) {
            return (Some(url), true);
        }
    }
    (lookup(&format!("g.{}", hex(&Sha256::digest(email.as_bytes())))), false)
}

/// URL for a key if it has a picture; queues a (re)check when needed.
fn lookup(key: &str) -> Option<String> {
    let k = known().read().ok().and_then(|m| m.get(key).copied());
    if needs_check(key) {
        start(key.to_string());
    }
    k.filter(|k| k.found).map(|k| format!("/api/v1/sender-avatars/{key}?v={}", k.checked.timestamp()))
}

fn needs_check(key: &str) -> bool {
    match known().read().ok().and_then(|m| m.get(key).copied()) {
        None => true,
        Some(k) => {
            let keep = if k.found { KEEP_FOUND_DAYS } else { KEEP_MISS_DAYS };
            Utc::now() - k.checked > Duration::days(keep)
        }
    }
}

fn start(key: String) {
    let Some(pool) = db().get().cloned() else { return };
    {
        let Ok(mut p) = pending().lock() else { return };
        if !p.insert(key.clone()) {
            return;
        }
    }
    tokio::spawn(async move {
        let _permit = limiter().acquire().await;
        let found = if let Some(domain) = key.strip_prefix("b.") {
            fetch_bimi(domain).await
        } else if let Some(hash) = key.strip_prefix("g.") {
            fetch_gravatar(hash).await
        } else {
            None
        };
        let now = Utc::now();
        let (mime, image) = match &found {
            Some((m, b)) => (Some(m.as_str()), Some(b.as_slice())),
            None => (None, None),
        };
        let saved = sqlx::query(
            "INSERT INTO sender_avatars (key, mime, image, checked_at) VALUES ($1, $2, $3, $4)
             ON CONFLICT (key) DO UPDATE SET mime = EXCLUDED.mime, image = EXCLUDED.image, checked_at = EXCLUDED.checked_at",
        )
        .bind(&key)
        .bind(mime)
        .bind(image)
        .bind(now)
        .execute(&pool)
        .await;
        if let Err(e) = saved {
            tracing::warn!(error = %e, "could not save sender picture");
        } else if let Ok(mut k) = known().write() {
            k.insert(key.clone(), Known { found: found.is_some(), checked: now });
        }
        if let Ok(mut p) = pending().lock() {
            p.remove(&key);
        }
    });
}

fn client() -> Option<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("PoPosta")
        .build()
        .ok()
}

async fn fetch_gravatar(hash: &str) -> Option<(String, Vec<u8>)> {
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let resp = client()?.get(format!("https://gravatar.com/avatar/{hash}?s=128&d=404")).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let mime = resp.headers().get(header::CONTENT_TYPE)?.to_str().ok()?.to_string();
    if !matches!(mime.as_str(), "image/jpeg" | "image/png" | "image/gif" | "image/webp") {
        return None;
    }
    let bytes = resp.bytes().await.ok()?;
    (bytes.len() <= MAX_PHOTO).then(|| (mime, bytes.to_vec()))
}

fn resolver() -> Option<&'static hickory_resolver::TokioAsyncResolver> {
    static R: OnceLock<Option<hickory_resolver::TokioAsyncResolver>> = OnceLock::new();
    R.get_or_init(|| hickory_resolver::TokioAsyncResolver::tokio_from_system_conf().ok()).as_ref()
}

/// The logo URL from the domain's BIMI record (the domain itself, then its
/// parent, as BIMI falls back to the organisational domain).
async fn bimi_location(domain: &str) -> Option<String> {
    let r = resolver()?;
    let labels: Vec<&str> = domain.split('.').collect();
    let mut tries = vec![domain.to_string()];
    if labels.len() > 2 {
        tries.push(labels[labels.len() - 2..].join("."));
    }
    for d in tries {
        let Ok(txt) = r.txt_lookup(format!("default._bimi.{d}.")).await else { continue };
        for rec in txt.iter() {
            let text: String = rec.txt_data().iter().map(|p| String::from_utf8_lossy(p).into_owned()).collect();
            if let Some(l) = bimi_logo(&text) {
                return Some(l);
            }
        }
    }
    None
}

/// `v=BIMI1; l=https://…/logo.svg; a=…` → the l= URL (https only).
pub fn bimi_logo(record: &str) -> Option<String> {
    let mut tags = record.split(';').map(|t| t.trim()).filter_map(|t| t.split_once('=')).map(|(k, v)| (k.trim().to_lowercase(), v.trim()));
    let (k, v) = tags.next()?;
    if k != "v" || !v.eq_ignore_ascii_case("BIMI1") {
        return None;
    }
    tags.find(|(k, _)| k == "l").map(|(_, v)| v.to_string()).filter(|l| l.starts_with("https://"))
}

async fn fetch_bimi(domain: &str) -> Option<(String, Vec<u8>)> {
    if domain.is_empty() || !domain.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-') {
        return None;
    }
    let url = url::Url::parse(&bimi_location(domain).await?).ok()?;
    let host = url.host_str()?.to_string();
    if crate::html::forbidden_host(&host) {
        return None;
    }
    // Refuse logo hosts that resolve to private addresses (SSRF guard).
    let addrs: Vec<_> = tokio::net::lookup_host((host.as_str(), url.port_or_known_default().unwrap_or(443))).await.ok()?.collect();
    if addrs.is_empty() || addrs.iter().any(|a| crate::html::forbidden_host(&a.ip().to_string())) {
        return None;
    }
    let resp = client()?.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = resp.bytes().await.ok()?;
    if bytes.len() > MAX_LOGO {
        return None;
    }
    let svg = std::str::from_utf8(&bytes).ok()?;
    safe_svg(svg).then(|| ("image/svg+xml".to_string(), bytes.to_vec()))
}

/// BIMI logos are SVG Tiny PS, which has no scripts, links or embedded
/// content; refuse anything that does.
pub fn safe_svg(svg: &str) -> bool {
    let low = svg.to_lowercase();
    if !low.contains("<svg") {
        return false;
    }
    let bad = ["<script", "javascript:", "<foreignobject", "<iframe", "<embed", "<object", "xlink:href=\"http", "href=\"http", "@import", "url(http"];
    if bad.iter().any(|b| low.contains(b)) {
        return false;
    }
    // Event handlers: on…= attributes after whitespace or a slash.
    let b = low.as_bytes();
    for (i, _) in low.match_indices("on") {
        if i == 0 || !(b[i - 1].is_ascii_whitespace() || b[i - 1] == b'/') {
            continue;
        }
        let rest = &low[i + 2..];
        let name_len = rest.bytes().take_while(|c| c.is_ascii_alphabetic()).count();
        if name_len > 0 && rest[name_len..].trim_start().starts_with('=') {
            return false;
        }
    }
    true
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// GET /api/v1/sender-avatars/{key} — a cached sender picture.
pub async fn serve(State(s): State<AppState>, _user: crate::auth::CurrentUser, Path(key): Path<String>) -> ApiResult<Response> {
    let row: Option<(Option<String>, Option<Vec<u8>>)> = sqlx::query_as("SELECT mime, image FROM sender_avatars WHERE key = $1")
        .bind(&key)
        .fetch_optional(&s.db)
        .await?;
    let Some((Some(mime), Some(image))) = row else {
        return Err(AppError::NotFound("No picture".into()));
    };
    let mut out = image.into_response();
    let h = out.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_str(&mime).unwrap_or(HeaderValue::from_static("application/octet-stream")));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=604800, immutable"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    // Opened directly, an SVG could otherwise run as a page of ours.
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; sandbox"));
    Ok(out)
}

/// Fills `auth` for received mail indexed before verification was kept.
async fn backfill_auth(state: &AppState) -> ApiResult<()> {
    for inbox in access::all_inboxes(&state.db).await? {
        let Some(account) = inbox.stalwart_account_id.clone() else { continue };
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT email_id, from_email FROM mail_index WHERE inbox_id = $1 AND auth IS NULL AND NOT is_sent AND NOT is_draft
             ORDER BY received_at DESC LIMIT 5000",
        )
        .bind(inbox.id)
        .fetch_all(&state.db)
        .await?;
        if rows.is_empty() {
            continue;
        }
        let from: HashMap<String, String> = rows.into_iter().collect();
        let ids: Vec<String> = from.keys().cloned().collect();
        for chunk in ids.chunks(200) {
            let r = state
                .st
                .jmap(vec![json!(["Email/get", {"accountId": account, "ids": chunk, "properties": ["id", "header:Authentication-Results:asText:all"]}, "0"])])
                .await?;
            let list = r.get("0")?["list"].as_array().cloned().unwrap_or_default();
            for e in list {
                let id = e["id"].as_str().unwrap_or("").to_string();
                let Some(f) = from.get(&id) else { continue };
                let auth = auth_from_headers(&e["header:Authentication-Results:asText:all"], f);
                sqlx::query("UPDATE mail_index SET auth = $3 WHERE inbox_id = $1 AND email_id = $2")
                    .bind(inbox.id)
                    .bind(&id)
                    .bind(&auth)
                    .execute(&state.db)
                    .await?;
            }
        }
        tracing::info!(inbox = %inbox.slug, "sender verification filled in");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const AR: &str = "mail.poposta.com; dkim=pass header.d=gmail.com header.s=20260707 header.b=kSrEcMh9; spf=pass smtp.mailfrom=a@gmail.com; iprev=pass policy.iprev=209.85.218.47; dmarc=pass header.from=gmail.com policy.dmarc=none";

    #[test]
    fn dmarc_verdicts() {
        assert_eq!(parse_auth(AR, "someone@gmail.com"), "pass:none");
        assert_eq!(parse_auth(&AR.replace("policy.dmarc=none", "policy.dmarc=reject"), "x@gmail.com"), "pass:reject");
        // Pass for another domain than the one in From is not a pass for it.
        assert_eq!(parse_auth(AR, "ceo@bank.example"), "none");
        assert_eq!(parse_auth("mx; dmarc=fail header.from=bank.example", "ceo@bank.example"), "fail");
        assert_eq!(parse_auth("mx; dkim=pass", "a@b.c"), "none");
        assert_eq!(parse_auth("", "a@b.c"), "none");
        assert_eq!(auth_from_headers(&json!([AR, "evil; dmarc=pass header.from=bank.example policy.dmarc=reject"]), "x@gmail.com"), "pass:none");
    }

    #[test]
    fn bimi_records() {
        assert_eq!(bimi_logo("v=BIMI1; l=https://x.example/logo.svg; a=https://x.example/vmc.pem").as_deref(), Some("https://x.example/logo.svg"));
        assert_eq!(bimi_logo("v=BIMI1; l=http://x.example/logo.svg"), None);
        assert_eq!(bimi_logo("v=spf1 -all"), None);
        assert_eq!(bimi_logo("v=BIMI1; l=;"), None);
    }

    /// Needs the network: `cargo test -p poposta-server -- --ignored live_`.
    #[tokio::test]
    #[ignore]
    async fn live_brand_logos() {
        for d in ["paypal.com", "linkedin.com", "cnn.com"] {
            let got = fetch_bimi(d).await;
            println!("{d}: {:?}", got.as_ref().map(|(m, b)| (m.clone(), b.len())));
        }
        assert!(fetch_bimi("paypal.com").await.is_some());
        assert!(fetch_bimi("example.com").await.is_none());
        assert!(fetch_gravatar(&hex(&Sha256::digest(b"test@example.com"))).await.is_none());
    }

    #[test]
    fn svg_safety() {
        assert!(safe_svg(r#"<svg version="1.2" baseProfile="tiny-ps"><title>X</title><path d="M0 0"/></svg>"#));
        assert!(!safe_svg(r#"<svg><script>alert(1)</script></svg>"#));
        assert!(!safe_svg(r#"<svg onload="alert(1)"></svg>"#));
        assert!(!safe_svg("<svg\nonclick = \"x()\"></svg>"));
        assert!(safe_svg(r#"<svg><text>Fashion on the go</text></svg>"#));
        assert!(!safe_svg(r#"<svg><a href="javascript:x()"/></svg>"#));
        assert!(!safe_svg("<html></html>"));
    }
}

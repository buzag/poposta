//! Web Push notifications when new mail arrives, for the installed app
//! (PWA on iOS and Android) and desktop browsers.
//!
//! Every person chooses per mailbox: every new message, new conversations
//! only, conversations assigned to them, or nothing; people only (no
//! newsletters or notifications); only during working hours; and whether
//! the sender and subject show on the lock screen. Payloads are encrypted
//! for the device (RFC 8291) and the request is signed with this server's
//! VAPID key (RFC 8292), made on first use and kept in `settings`.

use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError};
use crate::AppState;
use axum::extract::{Path, State};
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use chrono::{DateTime, Utc};
use p256::elliptic_curve::sec1::ToEncodedPoint;
use poposta_api_types::{ActionResult, NotifyMailbox, NotifySettings, NotifyUpdate, PushDevice, PushSubscribe};
use sha2::Sha256;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

const VAPID_SETTING: &str = "vapid_private_key";

// ---------------------------------------------------------------------------
// Crypto
// ---------------------------------------------------------------------------

/// This server's VAPID key, made on first use.
async fn vapid_key(db: &sqlx::PgPool) -> ApiResult<p256::SecretKey> {
    let read = || async {
        let v: Option<(String,)> = sqlx::query_as("SELECT value FROM settings WHERE key = $1").bind(VAPID_SETTING).fetch_optional(db).await?;
        Ok::<_, AppError>(v.and_then(|(v,)| B64.decode(v).ok()).and_then(|b| p256::SecretKey::from_slice(&b).ok()))
    };
    if let Some(k) = read().await? {
        return Ok(k);
    }
    let new = p256::SecretKey::random(&mut rand::rngs::OsRng);
    sqlx::query("INSERT INTO settings (key, value) VALUES ($1, $2) ON CONFLICT (key) DO NOTHING")
        .bind(VAPID_SETTING)
        .bind(B64.encode(new.to_bytes()))
        .execute(db)
        .await?;
    // Another request may have made one at the same moment: use the stored one.
    read().await?.ok_or_else(|| AppError::Other(anyhow::anyhow!("VAPID key could not be stored")))
}

fn public_key_b64(k: &p256::SecretKey) -> String {
    B64.encode(k.public_key().to_encoded_point(false).as_bytes())
}

/// The VAPID Authorization header for a push service.
fn vapid_header(key: &p256::SecretKey, endpoint: &str, subject: &str) -> Result<String, String> {
    use p256::ecdsa::signature::Signer;
    let u = url::Url::parse(endpoint).map_err(|e| e.to_string())?;
    let aud = u.origin().ascii_serialization();
    let header = B64.encode(br#"{"typ":"JWT","alg":"ES256"}"#);
    let exp = Utc::now().timestamp() + 12 * 3600;
    let claims = B64.encode(serde_json::json!({"aud": aud, "exp": exp, "sub": subject}).to_string());
    let signing = format!("{header}.{claims}");
    let sig: p256::ecdsa::Signature = p256::ecdsa::SigningKey::from(key).sign(signing.as_bytes());
    Ok(format!("vapid t={signing}.{}, k={}", B64.encode(sig.to_bytes()), public_key_b64(key)))
}

fn hkdf(salt: &[u8], ikm: &[u8], info: &[u8], len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    hkdf::Hkdf::<Sha256>::new(Some(salt), ikm).expand(info, &mut out).expect("valid length");
    out
}

/// RFC 8291 "aes128gcm" encryption of `plain` for a subscription, with a
/// given sender key and salt (random in real use; fixed in the test).
fn encrypt_with(plain: &[u8], ua_public: &[u8], auth: &[u8], as_secret: &p256::SecretKey, salt: &[u8; 16]) -> Result<Vec<u8>, String> {
    use aes_gcm::aead::{Aead, KeyInit};
    let ua = p256::PublicKey::from_sec1_bytes(ua_public).map_err(|_| "bad device key")?;
    let as_public = as_secret.public_key().to_encoded_point(false);
    let shared = p256::ecdh::diffie_hellman(as_secret.to_nonzero_scalar(), ua.as_affine());
    let mut key_info = b"WebPush: info\0".to_vec();
    key_info.extend_from_slice(ua_public);
    key_info.extend_from_slice(as_public.as_bytes());
    let ikm = hkdf(auth, shared.raw_secret_bytes(), &key_info, 32);
    let cek = hkdf(salt, &ikm, b"Content-Encoding: aes128gcm\0", 16);
    let nonce = hkdf(salt, &ikm, b"Content-Encoding: nonce\0", 12);
    let mut padded = plain.to_vec();
    padded.push(2); // the last (only) record
    let cipher = aes_gcm::Aes128Gcm::new_from_slice(&cek).map_err(|e| e.to_string())?;
    let sealed = cipher.encrypt(aes_gcm::Nonce::from_slice(&nonce), padded.as_slice()).map_err(|e| e.to_string())?;
    let mut body = salt.to_vec();
    body.extend_from_slice(&4096u32.to_be_bytes());
    body.push(as_public.as_bytes().len() as u8);
    body.extend_from_slice(as_public.as_bytes());
    body.extend_from_slice(&sealed);
    Ok(body)
}

fn encrypt(plain: &[u8], p256dh: &str, auth: &str) -> Result<Vec<u8>, String> {
    use rand::RngCore;
    let ua = B64.decode(p256dh.trim_end_matches('=')).map_err(|_| "bad device key")?;
    let auth = B64.decode(auth.trim_end_matches('=')).map_err(|_| "bad device secret")?;
    let mut salt = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut salt);
    encrypt_with(plain, &ua, &auth, &p256::SecretKey::random(&mut rand::rngs::OsRng), &salt)
}

// ---------------------------------------------------------------------------
// Sending
// ---------------------------------------------------------------------------

#[derive(sqlx::FromRow)]
struct Sub {
    id: Uuid,
    endpoint: String,
    p256dh: String,
    auth: String,
}

enum Outcome {
    Sent,
    Gone,
    Failed(String),
}

/// Browsers' own push services. A subscription can point nowhere else, so
/// the server never posts to an address a user typed in (SSRF).
pub fn push_service(endpoint: &str) -> bool {
    let Ok(u) = url::Url::parse(endpoint) else { return false };
    let Some(url::Host::Domain(h)) = u.host() else { return false };
    let h = h.to_ascii_lowercase();
    u.scheme() == "https"
        && u.port().is_none()
        && (h == "fcm.googleapis.com"
            || h == "android.googleapis.com"
            || h == "updates.push.services.mozilla.com"
            || h.ends_with(".push.services.mozilla.com")
            || h.ends_with(".notify.windows.com")
            || h == "web.push.apple.com"
            || h.ends_with(".push.apple.com"))
}

async fn send_one(http: &reqwest::Client, key: &p256::SecretKey, subject: &str, sub: &Sub, payload: &serde_json::Value) -> Outcome {
    if !push_service(&sub.endpoint) {
        return Outcome::Failed("not a known browser push service".into());
    }
    let body = match encrypt(payload.to_string().as_bytes(), &sub.p256dh, &sub.auth) {
        Ok(b) => b,
        Err(e) => return Outcome::Failed(e),
    };
    let auth = match vapid_header(key, &sub.endpoint, subject) {
        Ok(a) => a,
        Err(e) => return Outcome::Failed(e),
    };
    let r = http
        .post(&sub.endpoint)
        .header("TTL", "86400")
        .header("Urgency", "high")
        .header("Content-Encoding", "aes128gcm")
        .header("Content-Type", "application/octet-stream")
        .header("Authorization", auth)
        .timeout(std::time::Duration::from_secs(15))
        .body(body)
        .send()
        .await;
    match r {
        Ok(resp) if resp.status().is_success() => Outcome::Sent,
        Ok(resp) if matches!(resp.status().as_u16(), 404 | 410) => Outcome::Gone,
        // Only the status: the body is the push service's, not for users.
        Ok(resp) => Outcome::Failed(format!("the push service answered HTTP {}", resp.status())),
        Err(e) => Outcome::Failed(e.to_string()),
    }
}

/// Sends `payload` to every device of `user`; returns how many got it.
async fn send_to_user(s: &AppState, user: Uuid, payload: &serde_json::Value) -> ApiResult<usize> {
    let subs: Vec<Sub> = sqlx::query_as("SELECT id, endpoint, p256dh, auth FROM push_subscriptions WHERE user_id = $1")
        .bind(user)
        .fetch_all(&s.db)
        .await?;
    if subs.is_empty() {
        return Ok(0);
    }
    let key = vapid_key(&s.db).await?;
    let subject = subject(s);
    let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().map_err(anyhow::Error::from)?;
    let mut sent = 0;
    for sub in &subs {
        match send_one(&http, &key, &subject, sub, payload).await {
            Outcome::Sent => {
                sent += 1;
                sqlx::query("UPDATE push_subscriptions SET last_sent_at = now(), last_error = NULL WHERE id = $1").bind(sub.id).execute(&s.db).await?;
            }
            // The device unsubscribed or the app was removed.
            Outcome::Gone => {
                sqlx::query("DELETE FROM push_subscriptions WHERE id = $1").bind(sub.id).execute(&s.db).await?;
            }
            Outcome::Failed(e) => {
                tracing::warn!(error = %e, "push failed");
                sqlx::query("UPDATE push_subscriptions SET last_error = $2 WHERE id = $1").bind(sub.id).bind(&e).execute(&s.db).await?;
            }
        }
    }
    Ok(sent)
}

/// Who runs this server, for the push services (RFC 8292 "sub").
fn subject(s: &AppState) -> String {
    if s.cfg.public_url.starts_with("https://") {
        s.cfg.public_url.trim_end_matches('/').to_string()
    } else {
        "mailto:postmaster@localhost".into()
    }
}

#[derive(sqlx::FromRow)]
struct NewMail {
    thread_id: String,
    from_name: Option<String>,
    from_email: String,
    subject: String,
    preview: String,
    kind: Option<String>,
}

#[derive(sqlx::FromRow)]
struct Listener {
    user_id: Uuid,
    mode: String,
    people_only: bool,
    work_hours_only: bool,
    show_preview: bool,
}

/// Mail that just came into a mailbox: notify the people who want it.
/// Runs in the background after a sync.
pub fn new_mail(s: &AppState, inbox: &crate::access::InboxRow, email_ids: Vec<String>, new_threads: HashSet<String>) {
    if email_ids.is_empty() {
        return;
    }
    let (s, inbox) = (s.clone(), inbox.clone());
    tokio::spawn(async move {
        if let Err(e) = notify(&s, &inbox, &email_ids, &new_threads).await {
            tracing::warn!(inbox = %inbox.slug, error = ?e, "notifications failed");
        }
    });
}

async fn notify(s: &AppState, inbox: &crate::access::InboxRow, email_ids: &[String], new_threads: &HashSet<String>) -> ApiResult<()> {
    // Received mail in the Inbox (not spam, not old mail found by a resync).
    let mail: Vec<NewMail> = sqlx::query_as(
        "SELECT thread_id, from_name, from_email, subject, preview, kind FROM mail_index
         WHERE inbox_id = $1 AND email_id = ANY($2) AND NOT is_sent AND NOT is_draft AND in_inbox AND NOT in_spam AND NOT in_trash
           AND received_at > now() - interval '2 hours'
         ORDER BY received_at",
    )
    .bind(inbox.id)
    .bind(email_ids)
    .fetch_all(&s.db)
    .await?;
    if mail.is_empty() {
        return Ok(());
    }
    let listeners: Vec<Listener> = sqlx::query_as(
        "SELECT m.principal_id AS user_id, coalesce(p.mode, 'all') AS mode, coalesce(p.people_only, true) AS people_only,
                coalesce(p.work_hours_only, false) AS work_hours_only, coalesce(u.show_preview, true) AS show_preview
         FROM memberships m
         LEFT JOIN notify_prefs p ON p.user_id = m.principal_id AND p.inbox_id = m.inbox_id
         LEFT JOIN notify_user u ON u.user_id = m.principal_id
         WHERE m.inbox_id = $1 AND EXISTS (SELECT 1 FROM push_subscriptions s WHERE s.user_id = m.principal_id)",
    )
    .bind(inbox.id)
    .fetch_all(&s.db)
    .await?;
    if listeners.is_empty() {
        return Ok(());
    }
    let threads: Vec<String> = mail.iter().map(|m| m.thread_id.clone()).collect();
    let assigned: Vec<(String, Uuid)> = sqlx::query_as("SELECT thread_id, assignee_id FROM assignments WHERE inbox_id = $1 AND thread_id = ANY($2)")
        .bind(inbox.id)
        .bind(&threads)
        .fetch_all(&s.db)
        .await?;
    let assigned: HashMap<String, Uuid> = assigned.into_iter().collect();
    let mut working: Option<bool> = None;
    for l in listeners {
        if l.work_hours_only {
            if working.is_none() {
                let now = Utc::now();
                let cfg = crate::workhours::load(&s.db, inbox.id, chrono::Datelike::year(&now)..=chrono::Datelike::year(&now)).await?;
                // Without working hours every hour is one.
                working = Some(cfg.is_none_or(|c| c.working_secs(now, now + chrono::Duration::seconds(60)) > 0));
            }
            if working == Some(false) {
                continue;
            }
        }
        let picked: Vec<&NewMail> = mail
            .iter()
            .filter(|m| !l.people_only || m.kind.as_deref() == Some("human"))
            .filter(|m| match l.mode.as_str() {
                "all" => true,
                "new" => new_threads.contains(&m.thread_id),
                "mine" => assigned.get(&m.thread_id) == Some(&l.user_id),
                _ => false,
            })
            .collect();
        if picked.is_empty() {
            continue;
        }
        let payload = payload(inbox, &picked, l.show_preview);
        send_to_user(s, l.user_id, &payload).await?;
    }
    Ok(())
}

/// The notification: title, text, where a tap goes, and a tag so newer
/// mail in the same conversation replaces the older notification.
fn payload(inbox: &crate::access::InboxRow, mail: &[&NewMail], preview: bool) -> serde_json::Value {
    let mailbox = if inbox.display_name.is_empty() { inbox.address.clone() } else { inbox.display_name.clone() };
    let first = mail[0];
    let same_thread = mail.iter().all(|m| m.thread_id == first.thread_id);
    let url = if same_thread { format!("/i/{}/t/{}", inbox.slug, first.thread_id) } else { format!("/i/{}/inbox", inbox.slug) };
    let tag = if same_thread { format!("{}:{}", inbox.slug, first.thread_id) } else { format!("{}:new", inbox.slug) };
    let sender = |m: &NewMail| m.from_name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| m.from_email.clone());
    let (title, body) = if !preview {
        let n = mail.len();
        (mailbox.clone(), if n == 1 { "New mail".to_string() } else { format!("{n} new messages") })
    } else if mail.len() == 1 {
        let subj = if first.subject.trim().is_empty() { "(no subject)".to_string() } else { first.subject.clone() };
        let text: String = first.preview.chars().take(140).collect();
        (format!("{} · {mailbox}", sender(first)), if text.is_empty() { subj } else { format!("{subj}\n{text}") })
    } else {
        let mut names: Vec<String> = mail.iter().map(|m| sender(m)).collect();
        names.dedup();
        (format!("{} new messages · {mailbox}", mail.len()), names.join(", "))
    };
    serde_json::json!({ "title": title, "body": body, "url": url, "tag": tag })
}

// ---------------------------------------------------------------------------
// API
// ---------------------------------------------------------------------------

fn ms(t: DateTime<Utc>) -> i64 {
    t.timestamp_millis()
}

/// GET /api/v1/me/notifications
pub async fn settings(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<NotifySettings>> {
    let key = vapid_key(&s.db).await?;
    let preview: Option<(bool,)> = sqlx::query_as("SELECT show_preview FROM notify_user WHERE user_id = $1").bind(user.id).fetch_optional(&s.db).await?;
    type DevRow = (Uuid, String, String, DateTime<Utc>, Option<DateTime<Utc>>, Option<String>);
    let devices: Vec<DevRow> = sqlx::query_as(
        "SELECT id, device, endpoint, created_at, last_sent_at, last_error FROM push_subscriptions WHERE user_id = $1 ORDER BY created_at",
    )
    .bind(user.id)
    .fetch_all(&s.db)
    .await?;
    type BoxRow = (Uuid, String, String, Option<String>, Option<bool>, Option<bool>);
    let boxes: Vec<BoxRow> = sqlx::query_as(
        "SELECT i.id, i.display_name, i.address, p.mode, p.people_only, p.work_hours_only
         FROM memberships m JOIN inboxes i ON i.id = m.inbox_id
         LEFT JOIN notify_prefs p ON p.user_id = m.principal_id AND p.inbox_id = m.inbox_id
         WHERE m.principal_id = $1 ORDER BY i.display_name, i.address",
    )
    .bind(user.id)
    .fetch_all(&s.db)
    .await?;
    Ok(Json(NotifySettings {
        public_key: public_key_b64(&key),
        push_available: s.cfg.public_url.starts_with("https://"),
        show_preview: preview.map(|(p,)| p).unwrap_or(true),
        devices: devices
            .into_iter()
            .map(|(id, device, endpoint, created, sent, error)| PushDevice {
                id: id.to_string(),
                device,
                endpoint,
                created_at: ms(created),
                last_sent_at: sent.map(ms),
                last_error: error,
            })
            .collect(),
        mailboxes: boxes
            .into_iter()
            .map(|(id, name, address, mode, people, work)| NotifyMailbox {
                inbox_id: id.to_string(),
                name,
                address,
                mode: mode.unwrap_or_else(|| "all".into()),
                people_only: people.unwrap_or(true),
                work_hours_only: work.unwrap_or(false),
            })
            .collect(),
    }))
}

/// PUT /api/v1/me/notifications
pub async fn update(State(s): State<AppState>, user: CurrentUser, Json(req): Json<NotifyUpdate>) -> ApiResult<Json<ActionResult>> {
    if user.is_bot {
        return Err(AppError::Forbidden("Bots don't get notifications".into()));
    }
    let mut tx = s.db.begin().await?;
    sqlx::query("INSERT INTO notify_user (user_id, show_preview) VALUES ($1, $2) ON CONFLICT (user_id) DO UPDATE SET show_preview = EXCLUDED.show_preview")
        .bind(user.id)
        .bind(req.show_preview)
        .execute(&mut *tx)
        .await?;
    for m in &req.mailboxes {
        if !matches!(m.mode.as_str(), "all" | "new" | "mine" | "off") {
            return Err(AppError::BadRequest(format!("Unknown notification choice {}", m.mode)));
        }
        let id: Uuid = m.inbox_id.parse().map_err(|_| AppError::BadRequest("Unknown mailbox".into()))?;
        // Only mailboxes the person is in.
        sqlx::query(
            "INSERT INTO notify_prefs (user_id, inbox_id, mode, people_only, work_hours_only)
             SELECT $1, $2, $3, $4, $5 WHERE EXISTS (SELECT 1 FROM memberships WHERE principal_id = $1 AND inbox_id = $2)
             ON CONFLICT (user_id, inbox_id) DO UPDATE SET mode = EXCLUDED.mode, people_only = EXCLUDED.people_only, work_hours_only = EXCLUDED.work_hours_only",
        )
        .bind(user.id)
        .bind(id)
        .bind(&m.mode)
        .bind(m.people_only)
        .bind(m.work_hours_only)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Json(ActionResult { undo_token: None, message: "Notification settings saved".into() }))
}

/// POST /api/v1/me/push — this device wants notifications.
pub async fn subscribe(State(s): State<AppState>, user: CurrentUser, Json(req): Json<PushSubscribe>) -> ApiResult<Json<ActionResult>> {
    if user.is_bot {
        return Err(AppError::Forbidden("Bots don't get notifications".into()));
    }
    if !push_service(&req.endpoint) {
        return Err(AppError::BadRequest("Not a push address of a known browser push service".into()));
    }
    let ok_key = B64.decode(req.p256dh.trim_end_matches('=')).ok().is_some_and(|k| p256::PublicKey::from_sec1_bytes(&k).is_ok());
    if !ok_key || B64.decode(req.auth.trim_end_matches('=')).map(|a| a.len()).unwrap_or(0) < 16 {
        return Err(AppError::BadRequest("The device sent an unusable key".into()));
    }
    let device: String = req.device.trim().chars().take(80).collect();
    // One device can only belong to the person signed in on it now.
    sqlx::query(
        "INSERT INTO push_subscriptions (user_id, endpoint, p256dh, auth, device) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (endpoint) DO UPDATE SET user_id = EXCLUDED.user_id, p256dh = EXCLUDED.p256dh, auth = EXCLUDED.auth,
            device = EXCLUDED.device, last_error = NULL",
    )
    .bind(user.id)
    .bind(&req.endpoint)
    .bind(&req.p256dh)
    .bind(&req.auth)
    .bind(&device)
    .execute(&s.db)
    .await?;
    let n: (i64,) = sqlx::query_as("SELECT count(*) FROM push_subscriptions WHERE user_id = $1").bind(user.id).fetch_one(&s.db).await?;
    if n.0 > 20 {
        // Keep the newest 20 devices.
        sqlx::query("DELETE FROM push_subscriptions WHERE user_id = $1 AND id NOT IN (SELECT id FROM push_subscriptions WHERE user_id = $1 ORDER BY created_at DESC LIMIT 20)")
            .bind(user.id)
            .execute(&s.db)
            .await?;
    }
    Ok(Json(ActionResult { undo_token: None, message: format!("Notifications are on for {}", if device.is_empty() { "this device" } else { &device }) }))
}

/// DELETE /api/v1/me/push/{id}
pub async fn remove(State(s): State<AppState>, user: CurrentUser, Path(id): Path<Uuid>) -> ApiResult<Json<ActionResult>> {
    sqlx::query("DELETE FROM push_subscriptions WHERE id = $1 AND user_id = $2").bind(id).bind(user.id).execute(&s.db).await?;
    Ok(Json(ActionResult { undo_token: None, message: "Notifications turned off for that device".into() }))
}

/// POST /api/v1/me/push/test — a test notification to all my devices.
pub async fn test(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<ActionResult>> {
    let payload = serde_json::json!({
        "title": "PoPosta",
        "body": "Test notification: this is how new mail will look.",
        "url": "/",
        "tag": "test",
    });
    let n = send_to_user(&s, user.id, &payload).await?;
    if n == 0 {
        let err: Option<(Option<String>,)> =
            sqlx::query_as("SELECT last_error FROM push_subscriptions WHERE user_id = $1 ORDER BY created_at DESC LIMIT 1").bind(user.id).fetch_optional(&s.db).await?;
        return Err(AppError::BadRequest(match err {
            None => "No device has notifications turned on yet".into(),
            Some((e,)) => format!("The notification could not be sent: {}", e.unwrap_or_else(|| "the device is gone".into())),
        }));
    }
    Ok(Json(ActionResult { undo_token: None, message: format!("Test sent to {n} device{}", if n == 1 { "" } else { "s" }) }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_browser_push_services() {
        assert!(push_service("https://fcm.googleapis.com/fcm/send/abc"));
        assert!(push_service("https://updates.push.services.mozilla.com/wpush/v2/x"));
        assert!(push_service("https://web.push.apple.com/QK"));
        assert!(push_service("https://wns2-db5p.notify.windows.com/w/?token=x"));
        assert!(!push_service("https://127.0.0.1/x"));
        assert!(!push_service("https://evil.com/fcm.googleapis.com"));
        assert!(!push_service("https://fcm.googleapis.com.evil.com/x"));
        assert!(!push_service("https://fcm.googleapis.com:8080/x"));
        assert!(!push_service("http://fcm.googleapis.com/x"));
    }

    /// RFC 8291 Appendix A.
    #[test]
    fn rfc8291_example() {
        let d = |s: &str| B64.decode(s).unwrap();
        let as_secret = p256::SecretKey::from_slice(&d("yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw")).unwrap();
        let ua_public = d("BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4");
        let auth = d("BTBZMqHH6r4Tts7J_aSIgg");
        let salt: [u8; 16] = d("DGv6ra1nlYgDCS1FRnbzlw").try_into().unwrap();
        let body = encrypt_with(b"When I grow up, I want to be a watermelon", &ua_public, &auth, &as_secret, &salt).unwrap();
        assert_eq!(
            B64.encode(body),
            "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN"
        );
    }

    #[test]
    fn vapid_token_verifies() {
        use p256::ecdsa::signature::Verifier;
        let key = p256::SecretKey::random(&mut rand::rngs::OsRng);
        let h = vapid_header(&key, "https://fcm.googleapis.com/fcm/send/abc", "https://mail.example.com").unwrap();
        let t = h.strip_prefix("vapid t=").unwrap().split(", k=").next().unwrap();
        let (signed, sig) = t.rsplit_once('.').unwrap();
        let claims: serde_json::Value = serde_json::from_slice(&B64.decode(signed.split('.').nth(1).unwrap()).unwrap()).unwrap();
        assert_eq!(claims["aud"], "https://fcm.googleapis.com");
        let sig = p256::ecdsa::Signature::from_slice(&B64.decode(sig).unwrap()).unwrap();
        assert!(p256::ecdsa::VerifyingKey::from(key.public_key()).verify(signed.as_bytes(), &sig).is_ok());
    }

    #[test]
    fn notification_text() {
        let inbox = crate::access::InboxRow {
            id: Uuid::nil(),
            slug: "info".into(),
            address: "info@poposta.com".into(),
            display_name: "Info".into(),
            domain: "poposta.com".into(),
            stalwart_principal_id: String::new(),
            stalwart_account_id: None,
            autolabel_mode: String::new(),
            label_cap: 0,
            icon: None,
        };
        let m = |t: &str, n: &str| NewMail {
            thread_id: t.into(),
            from_name: Some(n.into()),
            from_email: "x@y.z".into(),
            subject: "Order 42".into(),
            preview: "Hello, where is my order?".into(),
            kind: Some("human".into()),
        };
        let (a, b) = (m("t1", "Anna"), m("t2", "Béla"));
        let p = payload(&inbox, &[&a], true);
        assert_eq!(p["title"], "Anna · Info");
        assert_eq!(p["body"], "Order 42\nHello, where is my order?");
        assert_eq!(p["url"], "/i/info/t/t1");
        let p = payload(&inbox, &[&a, &b], true);
        assert_eq!(p["title"], "2 new messages · Info");
        assert_eq!(p["url"], "/i/info/inbox");
        let p = payload(&inbox, &[&a], false);
        assert_eq!(p["title"], "Info");
        assert_eq!(p["body"], "New mail");
    }
}

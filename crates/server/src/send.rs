//! Shared drafts and sending.
//!
//! * Drafts are visible to the whole inbox, one editor at a time ("Take over").
//!   They live in our database for live preview and are mirrored to the
//!   inbox's Drafts mailbox in Stalwart every ~2 seconds.
//! * Send holds the message on the server for 6 seconds; Undo cancels it and
//!   reopens the draft. Closing the tab does not lose the message.

use crate::access::{self, InboxRow};
use crate::admin::audit;
use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError};
use crate::AppState;
use axum::extract::{Path, State};
use axum::Json;
use chrono::{DateTime, Utc};
use poposta_api_types::*;
use poposta_core::{display, recipients};
use poposta_stalwart::{list, s};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

pub const HOLD_SECONDS: i64 = 6;

type DraftRow = (
    Uuid, Uuid, Option<String>, Option<String>, Uuid, String, String, String, String, String, String,
    DateTime<Utc>, String, String, sqlx::types::Json<Vec<OutgoingAttachment>>,
);

const DRAFT_SELECT: &str = "SELECT d.id, d.inbox_id, d.thread_id, d.in_reply_to, d.editor_id, d.from_address, d.to_field, d.cc_field,
    d.bcc_field, d.subject, d.body, d.updated_at, u.name, u.email, d.attachments FROM drafts d JOIN users u ON u.id = d.editor_id";

fn to_info(r: DraftRow) -> DraftInfo {
    DraftInfo {
        id: r.0.to_string(),
        inbox_id: r.1.to_string(),
        thread_id: r.2,
        in_reply_to: r.3,
        editor: access::person(r.4, &r.12, &r.13),
        from_address: r.5,
        to: r.6,
        cc: r.7,
        bcc: r.8,
        subject: r.9,
        // Cleaned again on the way out: every reader puts this into the page,
        // and rows written by an older version (undo send) may hold raw HTML.
        body: crate::html::clean_compose(&r.10),
        updated_at: r.11.timestamp_millis(),
        attachments: r.14 .0,
    }
}

pub async fn drafts_for_thread(db: &PgPool, inbox: Uuid, thread: &str) -> ApiResult<Vec<DraftInfo>> {
    let rows: Vec<DraftRow> = sqlx::query_as(&format!("{DRAFT_SELECT} WHERE d.inbox_id = $1 AND d.thread_id = $2 ORDER BY d.updated_at"))
        .bind(inbox)
        .bind(thread)
        .fetch_all(db)
        .await?;
    Ok(rows.into_iter().map(to_info).collect())
}

async fn load_draft(db: &PgPool, id: &str) -> ApiResult<DraftInfo> {
    let id = Uuid::parse_str(id).map_err(|_| AppError::NotFound("Draft not found".into()))?;
    let row: Option<DraftRow> = sqlx::query_as(&format!("{DRAFT_SELECT} WHERE d.id = $1")).bind(id).fetch_optional(db).await?;
    row.map(to_info).ok_or_else(|| AppError::NotFound("Draft not found".into()))
}

async fn check_from(db: &PgPool, inbox: &InboxRow, from: &str) -> ApiResult<String> {
    let own = access::own_addresses(db, inbox).await?;
    if from.is_empty() {
        return Ok(inbox.address.clone());
    }
    own.into_iter()
        .find(|a| a.eq_ignore_ascii_case(from))
        .ok_or_else(|| AppError::BadRequest("You can only send from this inbox's addresses".into()))
}

/// Attachments and pasted images are named by blob id, and the id comes
/// from the client: each must be a file of this mailbox (uploaded to it, or
/// part of its mail). Otherwise a member of one mailbox could attach, and
/// so read, another mailbox's files.
async fn check_blobs(s: &AppState, inbox: &InboxRow, blobs: &[String]) -> ApiResult<()> {
    if blobs.is_empty() {
        return Ok(());
    }
    let ids: Vec<&str> = blobs.iter().map(String::as_str).collect();
    if ids.iter().all(|b| crate::threads::valid_blob(b)) && s.st.owns_blobs(inbox.account()?, &ids).await? {
        return Ok(());
    }
    Err(AppError::BadRequest("An attachment is not a file of this mailbox. Attach it again.".into()))
}

/// The blob ids a draft refers to: its attachments and the images in its body.
fn draft_blobs(d: &DraftInput, inbox: &InboxRow) -> Vec<String> {
    let (_, inline) = inline_images(&crate::html::clean_compose(&d.body), inbox);
    d.attachments
        .iter()
        .map(|a| a.blob_id.clone())
        .chain(inline.iter().filter_map(|p| p["blobId"].as_str().map(str::to_string)))
        .collect()
}

pub async fn create_draft(State(s): State<AppState>, user: CurrentUser, Json(d): Json<DraftInput>) -> ApiResult<Json<DraftInfo>> {
    let (inbox, _) = access::require(&s.db, &user, &d.inbox_id, Role::Drafter).await?;
    let from = check_from(&s.db, &inbox, &d.from_address).await?;
    check_blobs(&s, &inbox, &draft_blobs(&d, &inbox)).await?;
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO drafts (id, inbox_id, thread_id, in_reply_to, editor_id, created_by, from_address, to_field, cc_field, bcc_field, subject, body, attachments)
         VALUES ($1,$2,$3,$4,$5,$5,$6,$7,$8,$9,$10,$11,$12)",
    )
    .bind(id)
    .bind(inbox.id)
    .bind(&d.thread_id)
    .bind(&d.in_reply_to)
    .bind(user.id)
    .bind(&from)
    .bind(&d.to)
    .bind(&d.cc)
    .bind(&d.bcc)
    .bind(&d.subject)
    .bind(crate::html::clean_compose(&d.body))
    .bind(sqlx::types::Json(&d.attachments))
    .execute(&s.db)
    .await?;
    s.hub
        .to_inbox(inbox.id, ServerMsg::DraftChanged { inbox_id: inbox.id.to_string(), thread_id: d.thread_id.clone(), draft_id: id.to_string() })
        .await;
    Ok(Json(load_draft(&s.db, &id.to_string()).await?))
}

pub async fn get_draft(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<DraftInfo>> {
    let d = load_draft(&s.db, &id).await?;
    access::require(&s.db, &user, &d.inbox_id, Role::Viewer).await?;
    Ok(Json(d))
}

pub async fn save_draft(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>, Json(d): Json<DraftInput>) -> ApiResult<Json<DraftInfo>> {
    let current = load_draft(&s.db, &id).await?;
    let (inbox, _) = access::require(&s.db, &user, &current.inbox_id, Role::Drafter).await?;
    if current.editor.id != user.id.to_string() {
        return Err(AppError::Conflict(format!("{} is editing this draft", current.editor.name)));
    }
    let from = check_from(&s.db, &inbox, &d.from_address).await?;
    check_blobs(&s, &inbox, &draft_blobs(&d, &inbox)).await?;
    sqlx::query(
        "UPDATE drafts SET from_address = $2, to_field = $3, cc_field = $4, bcc_field = $5, subject = $6, body = $7,
         attachments = $8, stalwart_synced = false, updated_at = now() WHERE id = $1",
    )
    .bind(Uuid::parse_str(&id).unwrap_or_default())
    .bind(&from)
    .bind(&d.to)
    .bind(&d.cc)
    .bind(&d.bcc)
    .bind(&d.subject)
    .bind(crate::html::clean_compose(&d.body))
    .bind(sqlx::types::Json(&d.attachments))
    .execute(&s.db)
    .await?;
    s.hub
        .to_inbox(inbox.id, ServerMsg::DraftChanged { inbox_id: inbox.id.to_string(), thread_id: current.thread_id.clone(), draft_id: id.clone() })
        .await;
    Ok(Json(load_draft(&s.db, &id).await?))
}

pub async fn take_over(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<DraftInfo>> {
    let current = load_draft(&s.db, &id).await?;
    let (inbox, _) = access::require(&s.db, &user, &current.inbox_id, Role::Drafter).await?;
    sqlx::query("UPDATE drafts SET editor_id = $2, updated_at = now() WHERE id = $1")
        .bind(Uuid::parse_str(&id).unwrap_or_default())
        .bind(user.id)
        .execute(&s.db)
        .await?;
    let me = access::person(user.id, &user.name, &user.email);
    s.hub.to_inbox(inbox.id, ServerMsg::DraftTakenOver { draft_id: id.clone(), by: me }).await;
    audit(&s.db, Some(user.id), Some(inbox.id), "draft.taken_over", current.thread_id.as_deref(), Some(&current.editor.name), "web").await?;
    Ok(Json(load_draft(&s.db, &id).await?))
}

pub async fn delete_draft(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<ActionResult>> {
    let current = load_draft(&s.db, &id).await?;
    let (inbox, _) = access::require(&s.db, &user, &current.inbox_id, Role::Drafter).await?;
    let undo_token = match remove_draft(&s, &inbox, Uuid::parse_str(&id).unwrap_or_default()).await? {
        Some(row) => Some(crate::actions::save_draft_undo(&s.db, user.id, inbox.id, row).await?),
        None => None,
    };
    s.hub
        .to_inbox(inbox.id, ServerMsg::DraftChanged { inbox_id: inbox.id.to_string(), thread_id: current.thread_id.clone(), draft_id: id })
        .await;
    Ok(Json(ActionResult { undo_token, message: "Draft discarded".into() }))
}

/// Puts a discarded draft back as it was: same id, editor and text, so
/// someone who still has it open goes on editing it.
pub(crate) async fn restore_draft(s: &AppState, inbox: &InboxRow, row: &Value) -> ApiResult<()> {
    // Its copy in Stalwart is gone: the mirror makes a new one.
    let mut row = row.clone();
    row["stalwart_email_id"] = Value::Null;
    row["stalwart_synced"] = json!(false);
    sqlx::query("INSERT INTO drafts SELECT * FROM jsonb_populate_record(NULL::drafts, $1) ON CONFLICT (id) DO NOTHING")
        .bind(sqlx::types::Json(&row))
        .execute(&s.db)
        .await?;
    s.hub
        .to_inbox(
            inbox.id,
            ServerMsg::DraftChanged {
                inbox_id: inbox.id.to_string(),
                thread_id: row["thread_id"].as_str().map(str::to_string),
                draft_id: s_(&row["id"]),
            },
        )
        .await;
    Ok(())
}

/// Deletes a draft and its copy in Stalwart; returns the deleted row.
async fn remove_draft(s: &AppState, inbox: &InboxRow, id: Uuid) -> ApiResult<Option<Value>> {
    // Only a draft of this mailbox: the id comes from the client, and the
    // caller's role was checked for `inbox` alone.
    let row: Option<(sqlx::types::Json<Value>,)> = sqlx::query_as("DELETE FROM drafts WHERE id = $1 AND inbox_id = $2 RETURNING to_jsonb(drafts)")
        .bind(id)
        .bind(inbox.id)
        .fetch_optional(&s.db)
        .await?;
    let row = row.map(|r| r.0 .0);
    if let Some(eid) = row.as_ref().and_then(|r| r["stalwart_email_id"].as_str()) {
        if let Ok(account) = inbox.account() {
            let _ = s.st.jmap(vec![json!(["Email/set", {"accountId": account, "destroy": [eid]}, "0"])]).await;
        }
    }
    Ok(row)
}

// ---------------------------------------------------------------------------
// Building the message
// ---------------------------------------------------------------------------

struct Built {
    email: Value,
}

async fn build_email(s: &AppState, user: &CurrentUser, inbox: &InboxRow, d: &DraftInput, drafts_box: &str, for_send: bool) -> ApiResult<Built> {
    let from = check_from(&s.db, inbox, &d.from_address).await?;
    let to = recipients::parse_list(&d.to);
    let cc = recipients::parse_list(&d.cc);
    let bcc = recipients::parse_list(&d.bcc);
    if for_send && to.is_empty() && cc.is_empty() && bcc.is_empty() {
        return Err(AppError::BadRequest("Add at least one recipient".into()));
    }
    // The body is rich text from the composer; the signature is already in
    // it (copied in when the draft was started, editable by hand).
    let clean = crate::html::clean_compose(&d.body);
    // Images pasted into the composer become inline parts of the message.
    let (clean, inline) = inline_images(&clean, inbox);
    let clean = unproxy_images(&clean);
    let text = display::html_to_text(&clean);
    let html = format!(
        "<div style=\"font-family:Inter,Arial,sans-serif;font-size:14px;line-height:1.5\">{clean}</div>"
    );

    let mut in_reply_to: Option<Vec<String>> = None;
    let mut references: Option<Vec<String>> = None;
    if let Some(parent) = &d.in_reply_to {
        let r = s
            .st
            .jmap(vec![json!(["Email/get", {"accountId": inbox.account()?, "ids": [parent], "properties": ["messageId", "references"]}, "0"])])
            .await?;
        if let Some(p) = list(r.get("0")?).into_iter().next() {
            let mids: Vec<String> = p["messageId"].as_array().map(|a| a.iter().map(s_).collect()).unwrap_or_default();
            let mut refs: Vec<String> = p["references"].as_array().map(|a| a.iter().map(s_).collect()).unwrap_or_default();
            refs.extend(mids.iter().cloned());
            if !mids.is_empty() {
                in_reply_to = Some(mids);
                references = Some(refs);
            }
        }
    }
    let addrs = |v: Vec<Address>| -> Value {
        Value::Array(v.into_iter().map(|a| json!({"name": a.name, "email": a.email})).collect())
    };
    let mut email = json!({
        "mailboxIds": {drafts_box: true},
        "keywords": {"$draft": true, "$seen": true},
        "from": [{"name": access::from_name(&s.db, inbox, &from).await?, "email": from}],
        "subject": d.subject,
        "bodyValues": {"t": {"value": text}, "h": {"value": html}},
        "textBody": [{"partId": "t", "type": "text/plain"}],
        "htmlBody": [{"partId": "h", "type": "text/html"}],
    });
    if !d.attachments.is_empty() || !inline.is_empty() {
        // Checked here as well as when a draft is saved: this is the one
        // place every outgoing message and mirrored draft passes through.
        let blobs: Vec<String> = d
            .attachments
            .iter()
            .map(|a| a.blob_id.clone())
            .chain(inline.iter().filter_map(|p| p["blobId"].as_str().map(str::to_string)))
            .collect();
        check_blobs(s, inbox, &blobs).await?;
        email["attachments"] = Value::Array(
            inline
                .into_iter()
                .chain(d.attachments.iter().map(|a| json!({"blobId": a.blob_id, "type": a.mime_type, "name": a.name, "disposition": "attachment"})))
                .collect(),
        );
    }
    // Stalwart rejects null address fields; only send the ones in use.
    for (key, list) in [("to", to), ("cc", cc), ("bcc", bcc)] {
        if !list.is_empty() {
            email[key] = addrs(list);
        }
    }
    if let Some(v) = in_reply_to {
        email["inReplyTo"] = json!(v);
    }
    if let Some(v) = references {
        email["references"] = json!(v);
    }
    if for_send && s.cfg.sent_by_header {
        email["header:X-Sent-By:asText"] = json!(user.name);
    }
    Ok(Built { email })
}

/// The composer shows a pasted image from this mailbox's attachment URL
/// (`/api/v1/attachments/{inbox}/{blob}/{name}?mime=…`). In the mail itself
/// it becomes an inline part: the src turns into `cid:…`, and the part goes
/// into `attachments` with that cid (the server nests it as multipart/related).
fn inline_images(html: &str, inbox: &InboxRow) -> (String, Vec<Value>) {
    const P: &str = "src=\"/api/v1/attachments/";
    let (mut out, mut parts, mut rest) = (String::new(), Vec::new(), html);
    while let Some(i) = rest.find(P) {
        out.push_str(&rest[..i]);
        let after = &rest[i + P.len()..];
        let Some(end) = after.find('"') else {
            out.push_str(&rest[i..]);
            rest = "";
            break;
        };
        let url = &after[..end];
        let (path, query) = url.split_once('?').unwrap_or((url, ""));
        let segs: Vec<&str> = path.splitn(3, '/').collect();
        if segs.len() == 3 && (segs[0] == inbox.id.to_string() || segs[0] == inbox.slug) && crate::threads::valid_blob(&pct_decode(segs[1])) {
            let blob = pct_decode(segs[1]);
            let name = pct_decode(segs[2]);
            let mime = query
                .replace("&amp;", "&")
                .split('&')
                // `mime=` from the composer, `type=` from a viewed message
                // (forwarded with its inline images).
                .find_map(|kv| kv.strip_prefix("mime=").or_else(|| kv.strip_prefix("type=")).map(pct_decode))
                .filter(|m| m.starts_with("image/"))
                .unwrap_or_else(|| image_type(&name).to_string());
            let cid = format!("img{}.{}@poposta", parts.len() + 1, &Uuid::new_v4().simple().to_string()[..12]);
            out.push_str(&format!("src=\"cid:{cid}\""));
            parts.push(json!({"blobId": blob, "type": mime, "name": name, "disposition": "inline", "cid": cid}));
        } else {
            out.push_str(&rest[i..i + P.len() + end + 1]);
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    (out, parts)
}

/// Remote images in a forwarded message were shown through our image proxy;
/// in the mail itself they point at the original address again.
fn unproxy_images(html: &str) -> String {
    const P: &str = "src=\"/api/v1/image-proxy?";
    let (mut out, mut rest) = (String::new(), html);
    while let Some(i) = rest.find(P) {
        out.push_str(&rest[..i]);
        let after = &rest[i + P.len()..];
        let Some(end) = after.find('"') else {
            out.push_str(&rest[i..]);
            rest = "";
            break;
        };
        let remote = after[..end]
            .replace("&amp;", "&")
            .split('&')
            .find_map(|kv| kv.strip_prefix("url=").map(pct_decode))
            .filter(|u| u.starts_with("https://") || u.starts_with("http://"));
        match remote {
            Some(u) => out.push_str(&format!("src=\"{}\"", u.replace('&', "&amp;").replace('"', "&quot;"))),
            None => out.push_str("src=\"\""),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

fn image_type(name: &str) -> &'static str {
    match name.rsplit('.').next().map(str::to_lowercase).as_deref() {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        _ => "image/png",
    }
}

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            // Bytes, not a str slice: "%1é" would cut a character in half.
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn s_(v: &Value) -> String {
    s(v)
}

// ---------------------------------------------------------------------------
// Send with a 6 second hold
// ---------------------------------------------------------------------------

pub async fn send(State(s): State<AppState>, user: CurrentUser, Json(req): Json<SendRequest>) -> ApiResult<Json<SendAccepted>> {
    let d = &req.draft;
    let (inbox, _) = access::require(&s.db, &user, &d.inbox_id, Role::User).await?;
    let account = inbox.account()?.to_string();
    let boxes = access::boxes(&s.db, inbox.id).await?;

    // "Péter sent a reply 20 seconds ago — review before sending?"
    if let (Some(thread), Some(seen), false) = (&d.thread_id, &req.seen_latest, req.force) {
        let newer: Option<(String, DateTime<Utc>)> = sqlx::query_as(
            "SELECT m.email_id, m.received_at FROM mail_index m, mail_index seen
             WHERE m.inbox_id = $1 AND m.thread_id = $2 AND seen.inbox_id = $1 AND seen.email_id = $3
               AND m.is_sent AND NOT m.is_draft AND m.received_at > seen.received_at
             ORDER BY m.received_at DESC LIMIT 1",
        )
        .bind(inbox.id)
        .bind(thread)
        .bind(seen)
        .fetch_optional(&s.db)
        .await?;
        if let Some((eid, at)) = newer {
            let by: Option<(Uuid, String, String)> = sqlx::query_as(
                "SELECT u.id, u.name, u.email FROM audit_log a JOIN users u ON u.id = a.principal_id
                 WHERE a.inbox_id = $1 AND a.email_id = $2 AND a.action = 'message.sent' LIMIT 1",
            )
            .bind(inbox.id)
            .bind(&eid)
            .fetch_optional(&s.db)
            .await?;
            if let Some((uid, name, email)) = by.filter(|b| b.0 != user.id) {
                let secs = (Utc::now() - at).num_seconds().max(1);
                let ago = if secs < 90 { format!("{secs} seconds ago") } else { format!("{} minutes ago", secs / 60) };
                let conflict = SendConflict {
                    message: format!("{name} sent a reply {ago} — review before sending?"),
                    by: access::person(uid, &name, &email),
                    at: at.timestamp_millis(),
                };
                return Err(AppError::ConflictJson(serde_json::to_value(conflict).unwrap_or_default()));
            }
        }
    }

    let built = build_email(&s, &user, &inbox, d, &boxes.drafts, true).await?;
    let r = s
        .st
        .jmap(vec![json!(["Email/set", {"accountId": account, "create": {"m": built.email}}, "0"])])
        .await?;
    let created = &r.set_ok("0")?["created"]["m"];
    let email_id = s_(&created["id"]);
    let thread_id = created["threadId"].as_str().map(str::to_string).or_else(|| d.thread_id.clone());

    let pending = Uuid::new_v4();
    let send_at = Utc::now() + chrono::Duration::seconds(HOLD_SECONDS);
    sqlx::query(
        "INSERT INTO pending_sends (id, inbox_id, principal_id, draft_email_id, thread_id, payload, send_at, archive_after)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",
    )
    .bind(pending)
    .bind(inbox.id)
    .bind(user.id)
    .bind(&email_id)
    .bind(&thread_id)
    .bind(sqlx::types::Json(d))
    .bind(send_at)
    .bind(req.archive)
    .execute(&s.db)
    .await?;

    // Send & archive: the conversation leaves the Inbox now, for everyone,
    // not when the hold ends. Undoing the send brings it back.
    if req.archive {
        if let Some(thread) = &d.thread_id {
            if let Err(e) = archive_now(&s, &user, &inbox, thread, pending).await {
                tracing::warn!(error = %e, "send & archive: could not archive at once");
            }
        }
    }

    if let Some(did) = req.draft_id.as_deref().and_then(|x| Uuid::parse_str(x).ok()) {
        remove_draft(&s, &inbox, did).await?;
        s.hub
            .to_inbox(inbox.id, ServerMsg::DraftChanged { inbox_id: inbox.id.to_string(), thread_id: d.thread_id.clone(), draft_id: did.to_string() })
            .await;
    }
    Ok(Json(SendAccepted { pending_id: pending.to_string(), send_at: send_at.timestamp_millis() }))
}

/// Archives the thread being replied to and keeps the undo token with the
/// held message.
async fn archive_now(s: &AppState, user: &CurrentUser, inbox: &InboxRow, thread: &str, pending: Uuid) -> ApiResult<()> {
    let (in_inbox,): (bool,) =
        sqlx::query_as("SELECT EXISTS (SELECT 1 FROM mail_index WHERE inbox_id = $1 AND thread_id = $2 AND in_inbox AND NOT is_draft)")
            .bind(inbox.id)
            .bind(thread)
            .fetch_one(&s.db)
            .await?;
    if !in_inbox {
        return Ok(());
    }
    let r = crate::actions::run(s, user, inbox, &ThreadAction::Archive, &[thread.to_string()]).await?;
    let Some(token) = r.undo_token.as_deref().and_then(|t| Uuid::parse_str(t).ok()) else { return Ok(()) };
    // The send can be undone a little later than an ordinary action.
    sqlx::query("UPDATE undo_actions SET expires_at = now() + interval '2 minutes' WHERE id = $1")
        .bind(token)
        .execute(&s.db)
        .await?;
    sqlx::query("UPDATE pending_sends SET archive_undo = $2 WHERE id = $1")
        .bind(pending)
        .bind(token)
        .execute(&s.db)
        .await?;
    Ok(())
}

pub async fn undo_send(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<UndoSendResult>> {
    let pid = Uuid::parse_str(&id).map_err(|_| AppError::NotFound("Unknown message".into()))?;
    let row: Option<(Uuid, String, sqlx::types::Json<DraftInput>, Option<Uuid>)> = sqlx::query_as(
        "UPDATE pending_sends SET status = 'canceled' WHERE id = $1 AND principal_id = $2 AND status = 'pending'
         RETURNING inbox_id, draft_email_id, payload, archive_undo",
    )
    .bind(pid)
    .bind(user.id)
    .fetch_optional(&s.db)
    .await?;
    let (inbox_id, email_id, payload, archive_undo) = row.ok_or_else(|| AppError::Conflict("The message has already been sent".into()))?;
    // Send & archive: the conversation goes back to where it was.
    if let Some(token) = archive_undo {
        if let Err(e) = crate::actions::undo_by_id(&s, &user, token).await {
            tracing::warn!(error = %e, "undo send: could not restore the archived conversation");
        }
    }
    let inbox = access::inbox(&s.db, &inbox_id.to_string()).await?;
    let _ = s
        .st
        .jmap(vec![json!(["Email/set", {"accountId": inbox.account()?, "destroy": [email_id]}, "0"])])
        .await;
    // Reopen as a shared draft for the sender. The payload is what the client
    // sent: clean it like any other draft before colleagues see it.
    let d = payload.0;
    let from = check_from(&s.db, &inbox, &d.from_address).await.unwrap_or_else(|_| inbox.address.clone());
    let did = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO drafts (id, inbox_id, thread_id, in_reply_to, editor_id, created_by, from_address, to_field, cc_field, bcc_field, subject, body, attachments)
         VALUES ($1,$2,$3,$4,$5,$5,$6,$7,$8,$9,$10,$11,$12)",
    )
    .bind(did)
    .bind(inbox.id)
    .bind(&d.thread_id)
    .bind(&d.in_reply_to)
    .bind(user.id)
    .bind(&from)
    .bind(&d.to)
    .bind(&d.cc)
    .bind(&d.bcc)
    .bind(&d.subject)
    .bind(crate::html::clean_compose(&d.body))
    .bind(sqlx::types::Json(&d.attachments))
    .execute(&s.db)
    .await?;
    audit(&s.db, Some(user.id), Some(inbox.id), "message.send_undone", d.thread_id.as_deref(), None, "web").await?;
    s.hub
        .to_inbox(inbox.id, ServerMsg::DraftChanged { inbox_id: inbox.id.to_string(), thread_id: d.thread_id.clone(), draft_id: did.to_string() })
        .await;
    Ok(Json(UndoSendResult { draft: load_draft(&s.db, &did.to_string()).await? }))
}

/// Hands due messages to Stalwart and mirrors drafts.
pub fn spawn_sender(state: AppState) {
    // Each pass runs as its own task: a panic on one bad item ends that
    // pass, not the loop.
    let s = state.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let s = s.clone();
            match tokio::spawn(async move { send_due(&s).await }).await {
                Ok(Err(e)) => tracing::warn!(error = %e, "send pass failed"),
                Err(e) => tracing::error!(error = %e, "send pass crashed"),
                Ok(Ok(())) => {}
            }
        }
    });
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let s = state.clone();
            match tokio::spawn(async move { mirror_drafts(&s).await }).await {
                Ok(Err(e)) => tracing::warn!(error = %e, "draft mirror failed"),
                Err(e) => tracing::error!(error = %e, "draft mirror crashed"),
                Ok(Ok(())) => {}
            }
        }
    });
}

async fn send_due(s: &AppState) -> ApiResult<()> {
    let due: Vec<(Uuid, Uuid, Uuid, String, Option<String>, bool, sqlx::types::Json<DraftInput>)> = sqlx::query_as(
        "UPDATE pending_sends SET status = 'sending' WHERE id IN (
            SELECT id FROM pending_sends WHERE status = 'pending' AND send_at <= now() ORDER BY send_at FOR UPDATE SKIP LOCKED LIMIT 10)
         RETURNING id, inbox_id, principal_id, draft_email_id, thread_id, archive_after, payload",
    )
    .fetch_all(&s.db)
    .await?;
    for (id, inbox_id, principal, email_id, thread_id, archive, payload) in due {
        let result = deliver(s, inbox_id, principal, &email_id, thread_id.as_deref(), archive, &payload.0).await;
        let (status, err) = match &result {
            Ok(()) => ("sent", None),
            Err(e) => ("failed", Some(e.to_string())),
        };
        sqlx::query("UPDATE pending_sends SET status = $2, error = $3 WHERE id = $1")
            .bind(id)
            .bind(status)
            .bind(&err)
            .execute(&s.db)
            .await?;
        if let Some(e) = err {
            tracing::warn!(pending = %id, error = %e, "send failed");
        }
        s.hub.to_user(principal, ServerMsg::SendStatus { pending_id: id.to_string(), status: status.into() }).await;
    }
    Ok(())
}

pub(crate) async fn identity_for(s: &AppState, account: &str, inbox: &InboxRow, from: &str) -> ApiResult<String> {
    let r = s.st.jmap(vec![json!(["Identity/get", {"accountId": account}, "0"])]).await?;
    if let Some(i) = list(r.get("0")?).into_iter().find(|i| i["email"].as_str().is_some_and(|e| e.eq_ignore_ascii_case(from))) {
        return Ok(s_(&i["id"]));
    }
    let r = s
        .st
        .jmap(vec![json!(["Identity/set", {"accountId": account, "create": {"i": {"name": inbox.display_name, "email": from}}}, "0"])])
        .await?;
    Ok(s_(&r.set_ok("0")?["created"]["i"]["id"]))
}

async fn deliver(s: &AppState, inbox_id: Uuid, principal: Uuid, email_id: &str, thread_id: Option<&str>, archive: bool, d: &DraftInput) -> ApiResult<()> {
    let inbox = access::inbox(&s.db, &inbox_id.to_string()).await?;
    let account = inbox.account()?.to_string();
    let boxes = access::boxes(&s.db, inbox.id).await?;
    let from = if d.from_address.is_empty() { inbox.address.clone() } else { d.from_address.clone() };
    let identity = identity_for(s, &account, &inbox, &from).await?;
    let r = s
        .st
        .jmap(vec![json!(["EmailSubmission/set", {
            "accountId": account,
            "create": {"s": {"identityId": identity, "emailId": email_id}},
            "onSuccessUpdateEmail": {"#s": {
                format!("mailboxIds/{}", boxes.drafts): null,
                format!("mailboxIds/{}", boxes.sent): true,
                "keywords/$draft": null
            }}
        }, "0"])])
        .await?;
    r.set_ok("0")?;
    audit_sent(&s.db, principal, inbox.id, email_id, thread_id).await?;

    if archive {
        if let Some(t) = thread_id {
            let rows: Vec<(String, Vec<String>)> = sqlx::query_as(
                "SELECT email_id, mailbox_ids FROM mail_index WHERE inbox_id = $1 AND thread_id = $2 AND in_inbox",
            )
            .bind(inbox.id)
            .bind(t)
            .fetch_all(&s.db)
            .await?;
            let mut upd = serde_json::Map::new();
            for (eid, mb) in rows {
                let mut next: Vec<String> = mb.into_iter().filter(|m| *m != boxes.inbox).collect();
                if next.is_empty() {
                    next.push(boxes.archive.clone());
                }
                let m: serde_json::Map<String, Value> = next.into_iter().map(|x| (x, Value::Bool(true))).collect();
                upd.insert(eid, json!({"mailboxIds": Value::Object(m)}));
            }
            if !upd.is_empty() {
                let r = s.st.jmap(vec![json!(["Email/set", {"accountId": account, "update": upd}, "0"])]).await?;
                r.set_ok("0")?;
                audit(&s.db, Some(principal), Some(inbox.id), "thread.archived", Some(t), Some("send and archive"), "web").await?;
            }
        }
    }
    crate::mailindex::sync_inbox(s, &inbox).await?;
    Ok(())
}

async fn audit_sent(db: &PgPool, principal: Uuid, inbox: Uuid, email_id: &str, thread_id: Option<&str>) -> ApiResult<()> {
    sqlx::query(
        "INSERT INTO audit_log (principal_id, inbox_id, action, email_id, thread_id, via) VALUES ($1, $2, 'message.sent', $3, $4, 'web')",
    )
    .bind(principal)
    .bind(inbox)
    .bind(email_id)
    .bind(thread_id)
    .execute(db)
    .await?;
    Ok(())
}

async fn mirror_drafts(s: &AppState) -> ApiResult<()> {
    let due: Vec<(Uuid, Uuid, Uuid, Option<String>)> = sqlx::query_as(
        "SELECT id, inbox_id, editor_id, stalwart_email_id FROM drafts
         WHERE NOT stalwart_synced AND updated_at < now() - interval '1 second' LIMIT 20",
    )
    .fetch_all(&s.db)
    .await?;
    for (id, inbox_id, editor, old) in due {
        if let Err(e) = mirror_one(s, id, inbox_id, editor, old).await {
            tracing::warn!(draft = %id, error = %e, "draft mirror failed");
        }
    }
    Ok(())
}

async fn mirror_one(s: &AppState, id: Uuid, inbox_id: Uuid, editor: Uuid, old: Option<String>) -> ApiResult<()> {
    {
        let d = load_draft(&s.db, &id.to_string()).await?;
        let inbox = access::inbox(&s.db, &inbox_id.to_string()).await?;
        let Ok(account) = inbox.account().map(str::to_string) else { return Ok(()) };
        let Ok(boxes) = access::boxes(&s.db, inbox.id).await else { return Ok(()) };
        let user: Option<(String, String)> = sqlx::query_as("SELECT name, email FROM users WHERE id = $1")
            .bind(editor)
            .fetch_optional(&s.db)
            .await?;
        let Some((name, email)) = user else { return Ok(()) };
        let cu = CurrentUser { id: editor, email, name, is_admin: false, session_id: String::new(), is_bot: false, scopes: Vec::new() };
        let input = DraftInput {
            inbox_id: d.inbox_id.clone(),
            thread_id: d.thread_id.clone(),
            in_reply_to: d.in_reply_to.clone(),
            from_address: d.from_address.clone(),
            to: d.to.clone(),
            cc: d.cc.clone(),
            bcc: d.bcc.clone(),
            subject: d.subject.clone(),
            body: d.body.clone(),
            attachments: d.attachments.clone(),
        };
        let built = build_email(s, &cu, &inbox, &input, &boxes.drafts, false).await?;
        let mut calls = vec![json!(["Email/set", {"accountId": account, "create": {"m": built.email}}, "0"])];
        if let Some(old) = &old {
            calls.push(json!(["Email/set", {"accountId": account, "destroy": [old]}, "1"]));
        }
        let r = s.st.jmap(calls).await?;
        let new_id = s_(&r.set_ok("0")?["created"]["m"]["id"]);
        // Only mark synced if nobody saved again meanwhile.
        sqlx::query("UPDATE drafts SET stalwart_email_id = $2, stalwart_synced = (updated_at < now() - interval '1 second') WHERE id = $1")
            .bind(id)
            .bind(new_id)
            .execute(&s.db)
            .await?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Attachments: uploaded straight into the inbox's Stalwart account as blobs
// ---------------------------------------------------------------------------

pub const MAX_UPLOAD: usize = 25 * 1024 * 1024;

pub async fn upload(
    State(s): State<AppState>,
    user: CurrentUser,
    Path(inbox_ref): Path<String>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Json<OutgoingAttachment>> {
    let (inbox, _) = access::require(&s.db, &user, &inbox_ref, Role::Drafter).await?;
    if body.is_empty() {
        return Err(AppError::BadRequest("Empty file".into()));
    }
    if body.len() > MAX_UPLOAD {
        return Err(AppError::BadRequest("Attachments can be up to 25 MB".into()));
    }
    let mime = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty())
        .unwrap_or("application/octet-stream")
        .to_string();
    let raw_name = headers.get("x-filename").and_then(|v| v.to_str().ok()).unwrap_or("attachment");
    let name = url::form_urlencoded::parse(format!("n={raw_name}").as_bytes())
        .next()
        .map(|(_, v)| v.into_owned())
        .unwrap_or_else(|| "attachment".into())
        .replace(['/', '\\', '\r', '\n'], "_");
    let (blob_id, size) = s.st.upload(inbox.account()?, &mime, body.to_vec()).await?;
    Ok(Json(OutgoingAttachment { blob_id, name, mime_type: mime, size }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inbox() -> InboxRow {
        InboxRow {
            id: Uuid::nil(),
            slug: "info".into(),
            address: "info@example.com".into(),
            display_name: "Info".into(),
            domain: "example.com".into(),
            stalwart_principal_id: String::new(),
            stalwart_account_id: Some("a".into()),
            autolabel_mode: "existing".into(),
            label_cap: 200,
            icon: None,
        }
    }

    #[test]
    fn forwarded_images_keep_working() {
        let html = r#"<img src="https://example.org/a.png?x=1&amp;y=2"><img src="/api/v1/image-proxy?url=https%3A%2F%2Fexample.org%2Fb.png%3Fx%3D1%26y%3D2&amp;exp=1&amp;sig=z">"#;
        let out = unproxy_images(html);
        assert_eq!(out, r#"<img src="https://example.org/a.png?x=1&amp;y=2"><img src="https://example.org/b.png?x=1&amp;y=2">"#);
    }

    #[test]
    fn pasted_images_become_inline_parts() {
        let html = r#"<p>Hi <img src="/api/v1/attachments/info/Bxyz/my%20logo.png?mime=image%2Fpng" alt="x"> and <img src="/api/v1/attachments/other/B1/a.png"> <img src="https://e.com/a.png"></p>"#;
        let (out, parts) = inline_images(html, &inbox());
        assert_eq!(parts.len(), 1);
        let cid = parts[0]["cid"].as_str().unwrap();
        assert!(out.contains(&format!("src=\"cid:{cid}\"")));
        assert!(out.contains("/api/v1/attachments/other/B1/a.png"));
        assert!(out.contains("https://e.com/a.png"));
        assert_eq!(parts[0]["blobId"], "Bxyz");
        assert_eq!(parts[0]["name"], "my logo.png");
        assert_eq!(parts[0]["type"], "image/png");
        assert_eq!(parts[0]["disposition"], "inline");
    }
}

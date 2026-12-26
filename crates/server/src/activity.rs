//! A mailbox's live activity feed (mail in, mail out, what people and bots
//! did) and profile pictures for signed-in users.

use crate::access;
use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError};
use crate::AppState;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine;
use chrono::{DateTime, Utc};
use poposta_api_types::{ActionResult, ActivityItem, AvatarUpload, Role};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

#[derive(Deserialize)]
pub struct ActivityQuery {
    limit: Option<i64>,
    /// Only the team's replies to mail from people (no incoming mail, no
    /// automatic mail, no other actions).
    #[serde(default)]
    replies: bool,
    /// Only mail the team sent: replies and new messages.
    #[serde(default)]
    sent: bool,
}

/// What an audit action says in the feed.
fn describe(action: &str, reason: Option<&str>) -> String {
    let r = reason.filter(|r| !r.trim().is_empty());
    let base = match action {
        "message.sent" => "Sent",
        "message.send_undone" => "Took back a sent message",
        "thread.archived" => "Archived",
        "thread.inbox" => "Moved to Inbox",
        "thread.labeled" => "Labeled",
        "thread.unlabeled" => "Removed a label",
        "thread.starred" => "Starred",
        "thread.unstarred" => "Unstarred",
        "thread.spam" => "Reported spam",
        "thread.not_spam" => "Marked not spam",
        "thread.trashed" | "thread.trash" => "Moved to Trash",
        "thread.untrashed" | "thread.untrash" => "Restored from Trash",
        "thread.deleted" | "thread.delete_forever" => "Deleted forever",
        "thread.assigned" => "Assigned",
        "thread.unassigned" => "Unassigned",
        "action.undone" => "Undid an action",
        "label.created" => "Created a label",
        "label.deleted" => "Deleted a label",
        "label.renamed" | "label.updated" => "Changed a label",
        "member.invited" => "Invited someone",
        "member.role_changed" => "Changed a role",
        "member.removed" => "Removed someone",
        "alias.added" => "Added an alias",
        "alias.removed" => "Removed an alias",
        "bot.created" => "Added a bot",
        "bot.deleted" => "Removed a bot",
        "template.created" => "Created a template",
        "template.updated" => "Changed a template",
        "template.deleted" => "Deleted a template",
        "mail.imported" => "Imported mail",
        other => return humanize(other, r),
    };
    match (action, r) {
        ("thread.labeled" | "thread.unlabeled" | "thread.assigned" | "label.created" | "alias.added" | "member.invited"
            | "template.created" | "template.updated" | "template.deleted" | "mail.imported", Some(r)) => format!("{base}: {r}"),
        _ => base.to_string(),
    }
}

fn humanize(action: &str, reason: Option<&str>) -> String {
    let mut s: String = action.replace(['.', '_'], " ");
    if let Some(c) = s.get(0..1) {
        s = c.to_uppercase() + &s[1..];
    }
    match reason {
        Some(r) => format!("{s}: {r}"),
        None => s,
    }
}

fn addrs(v: &Option<sqlx::types::Json<Value>>) -> String {
    v.as_ref()
        .and_then(|j| j.0.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .map(|a| {
            let name = a["name"].as_str().unwrap_or("").trim();
            if name.is_empty() { a["email"].as_str().unwrap_or("").to_string() } else { name.to_string() }
        })
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

type AuditRow = (
    DateTime<Utc>,
    String,
    Option<String>,
    Option<String>,
    Option<Uuid>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<sqlx::types::Json<Value>>,
    Option<String>,
    Option<DateTime<Utc>>,
    Option<String>,
    Option<String>,
);

/// GET /api/v1/inboxes/{inbox}/activity — newest first. Sign-ins and
/// personal read state are left out.
pub async fn feed(State(s): State<AppState>, user: CurrentUser, Path(inbox): Path<String>, Query(q): Query<ActivityQuery>) -> ApiResult<Json<Vec<ActivityItem>>> {
    let (inbox, _) = access::require(&s.db, &user, &inbox, Role::Viewer).await?;
    let limit = q.limit.unwrap_or(40).clamp(1, 200);
    let received: Vec<(DateTime<Utc>, Option<String>, String, String, String, String)> = if q.replies || q.sent {
        Vec::new()
    } else {
        sqlx::query_as(
            "SELECT received_at, from_name, from_email, subject, preview, thread_id FROM mail_index
             WHERE inbox_id = $1 AND NOT is_sent AND NOT is_draft AND NOT in_spam
             ORDER BY received_at DESC LIMIT $2",
        )
        .bind(inbox.id)
        .bind(limit)
        .fetch_all(&s.db)
        .await?
    };
    // Replies: sent messages in conversations where a person wrote before.
    let only_replies = if q.replies {
        " AND a.action = 'message.sent' AND EXISTS (SELECT 1 FROM mail_index h
            WHERE h.inbox_id = a.inbox_id AND h.thread_id = a.thread_id AND NOT h.is_sent AND NOT h.is_draft
              AND h.kind = 'human' AND h.received_at < a.at)"
    } else if q.sent {
        " AND a.action = 'message.sent'"
    } else {
        ""
    };
    let audits: Vec<AuditRow> = sqlx::query_as(&format!(
        "SELECT a.at, a.action, a.thread_id, a.reason, u.id, u.name, u.email, u.kind,
                m.subject, m.to_json, m.preview,
                (SELECT max(r.received_at) FROM mail_index r
                  WHERE r.inbox_id = a.inbox_id AND r.thread_id = a.thread_id AND NOT r.is_sent AND NOT r.is_draft AND r.received_at < a.at),
                (SELECT t.subject FROM mail_index t WHERE t.inbox_id = a.inbox_id AND t.thread_id = a.thread_id ORDER BY t.received_at DESC LIMIT 1),
                a.via
         FROM audit_log a
         LEFT JOIN users u ON u.id = a.principal_id
         LEFT JOIN mail_index m ON m.inbox_id = a.inbox_id AND m.email_id = a.email_id
         WHERE a.inbox_id = $1 AND a.action NOT LIKE 'auth.%' AND a.action NOT LIKE 'sessions.%'
           AND a.action NOT IN ('thread.read', 'thread.unread', 'user.session_ended'){only_replies}
         ORDER BY a.at DESC LIMIT $2",
    ))
    .bind(inbox.id)
    .bind(limit)
    .fetch_all(&s.db)
    .await?;

    let mut items: Vec<ActivityItem> = received
        .into_iter()
        .map(|(at, name, email, subject, preview, thread)| ActivityItem {
            at: at.timestamp_millis(),
            kind: "received".into(),
            actor: None,
            actor_is_bot: false,
            text: "New mail".into(),
            who: name.filter(|n| !n.trim().is_empty()).unwrap_or(email),
            subject,
            preview,
            thread_id: Some(thread),
            response_minutes: None,
        })
        .collect();
    for (at, action, thread, reason, uid, uname, uemail, kind, msubject, to, mpreview, prev_in, tsubject, via) in audits {
        let sent = action == "message.sent";
        let actor = uid.map(|id| access::person(id, uname.as_deref().unwrap_or(""), uemail.as_deref().unwrap_or("")));
        items.push(ActivityItem {
            at: at.timestamp_millis(),
            kind: if sent { "sent".into() } else { action.clone() },
            actor,
            actor_is_bot: kind.as_deref() == Some("bot") || via.as_deref() == Some("mcp"),
            text: describe(&action, reason.as_deref()),
            who: if sent { addrs(&to) } else { String::new() },
            subject: msubject.or(tsubject).unwrap_or_default(),
            preview: if sent { mpreview.unwrap_or_default() } else { String::new() },
            thread_id: thread,
            response_minutes: if sent { prev_in.map(|p| (at - p).num_minutes().max(0)) } else { None },
        });
    }
    items.sort_by(|a, b| b.at.cmp(&a.at));
    items.truncate(limit as usize);
    Ok(Json(items))
}

/// GET /api/v1/users/{id}/avatar — signed-in users only.
pub async fn avatar(State(s): State<AppState>, _user: CurrentUser, Path(id): Path<Uuid>) -> ApiResult<Response> {
    let row: Option<(Option<Vec<u8>>,)> = sqlx::query_as("SELECT avatar FROM users WHERE id = $1").bind(id).fetch_optional(&s.db).await?;
    let bytes = row.and_then(|(a,)| a).ok_or_else(|| AppError::NotFound("No picture".into()))?;
    let mut out = Body::from(bytes).into_response();
    let h = out.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
    // The URL changes with each new picture.
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=604800, immutable"));
    h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    Ok(out)
}

/// PUT /api/v1/me/avatar — a cropped JPEG from the browser.
pub async fn set_avatar(State(s): State<AppState>, user: CurrentUser, Json(req): Json<AvatarUpload>) -> ApiResult<Json<ActionResult>> {
    let b64 = req
        .data_url
        .strip_prefix("data:image/jpeg;base64,")
        .ok_or_else(|| AppError::BadRequest("Send the picture as a JPEG".into()))?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .map_err(|_| AppError::BadRequest("The picture could not be read".into()))?;
    if bytes.len() < 4 || bytes[0..3] != [0xFF, 0xD8, 0xFF] {
        return Err(AppError::BadRequest("The picture must be a JPEG".into()));
    }
    if bytes.len() > 300 * 1024 {
        return Err(AppError::BadRequest("The picture is too large".into()));
    }
    let (v,): (i64,) = sqlx::query_as("UPDATE users SET avatar = $2, avatar_version = avatar_version + 1 WHERE id = $1 RETURNING avatar_version")
        .bind(user.id)
        .bind(&bytes)
        .fetch_one(&s.db)
        .await?;
    access::set_avatar(user.id, Some(v));
    Ok(Json(ActionResult { undo_token: None, message: "Profile picture saved".into() }))
}

/// DELETE /api/v1/me/avatar
pub async fn remove_avatar(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<ActionResult>> {
    sqlx::query("UPDATE users SET avatar = NULL WHERE id = $1").bind(user.id).execute(&s.db).await?;
    access::set_avatar(user.id, None);
    Ok(Json(ActionResult { undo_token: None, message: "Profile picture removed".into() }))
}

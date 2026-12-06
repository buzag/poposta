//! Message retention and the Trash.
//!
//! Mail is kept at least `min_days` after it was sent or received (180 by
//! default; a mailbox follows the server-wide rule unless an admin gives it
//! its own). Until then nobody can delete it forever, not even from Trash.
//! Trash and Spam are emptied automatically: a message goes `TRASH_DAYS`
//! after it was put there, or when its retention ends, whichever is later.
//! Stalwart's own Trash expiry is switched off so that it can't delete mail
//! the rule still keeps.

use crate::access::{self, InboxRow};
use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError};
use crate::AppState;
use axum::extract::{Path, State};
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use poposta_api_types::{ActionResult, RetentionSettings, RetentionUpdate, Role};
use serde_json::json;
use std::collections::HashMap;
use uuid::Uuid;

/// Days a message stays in Trash (or Spam) before it is deleted.
pub const TRASH_DAYS: i64 = 30;
const MAX_DAYS: i32 = 36500;

/// The server-wide rule.
pub async fn global_days(db: &sqlx::PgPool) -> ApiResult<i32> {
    Ok(sqlx::query_scalar::<_, i32>("SELECT min_days FROM retention_global").fetch_optional(db).await?.unwrap_or(180))
}

/// Each mailbox's rule in days (its own, or the server-wide one).
pub async fn days_by_inbox(db: &sqlx::PgPool, inboxes: &[Uuid]) -> ApiResult<HashMap<Uuid, i32>> {
    let rows: Vec<(Uuid, i32)> = sqlx::query_as(
        "SELECT i.id, COALESCE(i.retention_days, (SELECT min_days FROM retention_global), 180) FROM inboxes i WHERE i.id = ANY($1)",
    )
    .bind(inboxes)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().collect())
}

pub async fn days_for(db: &sqlx::PgPool, inbox: Uuid) -> ApiResult<i32> {
    Ok(days_by_inbox(db, &[inbox]).await?.get(&inbox).copied().unwrap_or(180))
}

/// Until when the rule keeps a message sent or received at `at`.
pub fn kept_until(at: DateTime<Utc>, days: i32) -> DateTime<Utc> {
    at + Duration::days(days as i64)
}

/// When a message in Trash or Spam is deleted automatically.
pub fn deletes_at(received: DateTime<Utc>, trashed: Option<DateTime<Utc>>, days: i32) -> DateTime<Utc> {
    let trash_end = trashed.unwrap_or_else(Utc::now) + Duration::days(TRASH_DAYS);
    trash_end.max(kept_until(received, days))
}

/// "for 180 days" / "no minimum"
fn describe(days: i32) -> String {
    match days {
        0 => "may be deleted at once".into(),
        1 => "kept at least 1 day".into(),
        d => format!("kept at least {d} days"),
    }
}

fn check_days(d: i32) -> ApiResult<i32> {
    if !(0..=MAX_DAYS).contains(&d) {
        return Err(AppError::BadRequest(format!("Enter 0 to {MAX_DAYS} days")));
    }
    Ok(d)
}

/// GET /api/v1/retention — the server-wide rule.
pub async fn get_global(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<RetentionSettings>> {
    let g = global_days(&s.db).await?;
    Ok(Json(RetentionSettings { min_days: g, inherit: true, global_days: g, trash_days: TRASH_DAYS as i32, can_edit: user.is_admin }))
}

/// PUT /api/v1/retention — PoPosta admins.
pub async fn put_global(State(s): State<AppState>, user: CurrentUser, Json(req): Json<RetentionUpdate>) -> ApiResult<Json<ActionResult>> {
    if !user.is_admin {
        return Err(AppError::Forbidden("Only PoPosta admins can change how long mail is kept".into()));
    }
    let d = check_days(req.min_days)?;
    sqlx::query(
        "INSERT INTO retention_global (id, min_days, updated_by, updated_at) VALUES (true, $1, $2, now())
         ON CONFLICT (id) DO UPDATE SET min_days = EXCLUDED.min_days, updated_by = EXCLUDED.updated_by, updated_at = now()",
    )
    .bind(d)
    .bind(user.id)
    .execute(&s.db)
    .await?;
    crate::admin::audit(&s.db, Some(user.id), None, "retention.server_changed", None, Some(&format!("{d} days")), "web").await?;
    Ok(Json(ActionResult { undo_token: None, message: format!("Mail in every mailbox that follows this rule is {}", describe(d)) }))
}

async fn inbox_for(s: &AppState, user: &CurrentUser, inbox: &str) -> ApiResult<InboxRow> {
    if user.is_admin {
        access::inbox(&s.db, inbox).await
    } else {
        Ok(access::require(&s.db, user, inbox, Role::Viewer).await?.0)
    }
}

/// GET /api/v1/inboxes/{inbox}/retention
pub async fn get(State(s): State<AppState>, user: CurrentUser, Path(inbox): Path<String>) -> ApiResult<Json<RetentionSettings>> {
    let inbox = inbox_for(&s, &user, &inbox).await?;
    let own: Option<i32> = sqlx::query_scalar("SELECT retention_days FROM inboxes WHERE id = $1").bind(inbox.id).fetch_one(&s.db).await?;
    let g = global_days(&s.db).await?;
    Ok(Json(RetentionSettings {
        min_days: own.unwrap_or(g),
        inherit: own.is_none(),
        global_days: g,
        trash_days: TRASH_DAYS as i32,
        can_edit: user.is_admin,
    }))
}

/// PUT /api/v1/inboxes/{inbox}/retention — PoPosta admins (a Manager could
/// otherwise shorten the rule and delete mail it should keep).
pub async fn put(State(s): State<AppState>, user: CurrentUser, Path(inbox): Path<String>, Json(req): Json<RetentionUpdate>) -> ApiResult<Json<ActionResult>> {
    if !user.is_admin {
        return Err(AppError::Forbidden("Only PoPosta admins can change how long mail is kept".into()));
    }
    let inbox = access::inbox(&s.db, &inbox).await?;
    let own = if req.inherit { None } else { Some(check_days(req.min_days)?) };
    sqlx::query("UPDATE inboxes SET retention_days = $2 WHERE id = $1").bind(inbox.id).bind(own).execute(&s.db).await?;
    let detail = own.map(|d| format!("{d} days")).unwrap_or_else(|| "follows the server-wide rule".into());
    crate::admin::audit(&s.db, Some(user.id), Some(inbox.id), "retention.changed", None, Some(&detail), "web").await?;
    let message = match own {
        Some(d) => format!("Mail in {} is {}", inbox.address, describe(d)),
        None => format!("{} follows the rule of all mailboxes", inbox.address),
    };
    Ok(Json(ActionResult { undo_token: None, message }))
}

/// Switches off Stalwart's own Trash/Spam expiry, then empties Trash and
/// Spam once an hour.
pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        match state.st.disable_trash_expiry().await {
            Ok(true) => tracing::info!("Stalwart's own Trash expiry switched off: PoPosta empties Trash (retention rule)"),
            Ok(false) => {}
            Err(e) => tracing::warn!(error = %e, "could not switch off Stalwart's Trash expiry: it may delete mail in Trash after 30 days"),
        }
        loop {
            if let Err(e) = purge(&state).await {
                tracing::warn!(error = %e, "emptying Trash failed");
            }
            tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
        }
    });
}

/// Deletes the messages whose time in Trash (or Spam) and retention are both over.
async fn purge(s: &AppState) -> ApiResult<()> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT m.inbox_id, m.email_id FROM mail_index m JOIN inboxes i ON i.id = m.inbox_id
         WHERE (m.in_trash OR m.in_spam) AND NOT m.in_inbox AND cardinality(m.labels) = 0 AND cardinality(m.mailbox_ids) = 1
           AND m.trashed_at < now() - make_interval(days => $1)
           AND m.received_at < now() - make_interval(days => COALESCE(i.retention_days, (SELECT min_days FROM retention_global), 180))
         LIMIT 5000",
    )
    .bind(TRASH_DAYS as i32)
    .fetch_all(&s.db)
    .await?;
    let mut by_inbox: HashMap<Uuid, Vec<String>> = HashMap::new();
    for (i, e) in rows {
        by_inbox.entry(i).or_default().push(e);
    }
    for inbox in access::all_inboxes(&s.db).await? {
        let Some(ids) = by_inbox.remove(&inbox.id) else { continue };
        let Ok(account) = inbox.account() else { continue };
        let mut gone = 0usize;
        for chunk in ids.chunks(200) {
            let r = s.st.jmap(vec![json!(["Email/set", {"accountId": account, "destroy": chunk}, "0"])]).await?;
            gone += r.get("0").ok().and_then(|v| v["destroyed"].as_array().map(|a| a.len())).unwrap_or(0);
        }
        crate::mailindex::sync_inbox(s, &inbox).await?;
        if gone > 0 {
            tracing::info!(inbox = %inbox.slug, messages = gone, "emptied Trash");
            let detail = format!("{gone} messages deleted from Trash and Spam ({TRASH_DAYS} days there, retention over)");
            crate::admin::audit(&s.db, None, Some(inbox.id), "mail.purged", None, Some(&detail), "system").await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deletion_waits_for_both() {
        let t = |d: &str| DateTime::parse_from_rfc3339(d).unwrap().with_timezone(&Utc);
        // Received long ago, trashed today: 30 days in Trash.
        assert_eq!(deletes_at(t("2026-01-01T00:00:00Z"), Some(t("2026-12-01T00:00:00Z")), 180), t("2026-12-31T00:00:00Z"));
        // Received recently: the retention rule keeps it longer.
        assert_eq!(deletes_at(t("2026-11-30T00:00:00Z"), Some(t("2026-12-01T00:00:00Z")), 180), t("2027-05-29T00:00:00Z"));
        // No retention: just the 30 days.
        assert_eq!(deletes_at(t("2026-11-30T00:00:00Z"), Some(t("2026-12-01T00:00:00Z")), 0), t("2026-12-31T00:00:00Z"));
    }
}

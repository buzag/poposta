//! Per-user read state. A message is unread for a user unless it has a read
//! row, or it is older than the user's watermark without an unread exception.
//! Mail the inbox sent itself never counts as unread.

use crate::access;
use crate::auth::CurrentUser;
use crate::error::ApiResult;
use crate::AppState;
use axum::extract::State;
use axum::Json;
use poposta_api_types::{ActionResult, MarkAllReadRequest, Role};
use sqlx::PgPool;
use uuid::Uuid;

/// SQL predicate "message `m` is unread for the user in `user_expr`".
pub fn unread_sql(user_expr: &str) -> String {
    format!(
        "(NOT m.is_sent AND NOT m.is_draft
          AND NOT EXISTS (SELECT 1 FROM user_reads r WHERE r.user_id = {u} AND r.inbox_id = m.inbox_id AND r.email_id = m.email_id)
          AND (NOT EXISTS (SELECT 1 FROM read_watermarks w WHERE w.user_id = {u} AND w.inbox_id = m.inbox_id AND w.read_before >= m.received_at)
               OR EXISTS (SELECT 1 FROM unread_exceptions x WHERE x.user_id = {u} AND x.inbox_id = m.inbox_id AND x.email_id = m.email_id)))",
        u = user_expr
    )
}

pub async fn mark_threads_read(db: &PgPool, user: Uuid, inbox: Uuid, threads: &[String]) -> ApiResult<u64> {
    let mut tx = db.begin().await?;
    let n = sqlx::query(
        "INSERT INTO user_reads (user_id, inbox_id, email_id)
         SELECT $1, inbox_id, email_id FROM mail_index WHERE inbox_id = $2 AND thread_id = ANY($3) AND NOT is_draft
         ON CONFLICT DO NOTHING",
    )
    .bind(user)
    .bind(inbox)
    .bind(threads)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    sqlx::query(
        "DELETE FROM unread_exceptions WHERE user_id = $1 AND inbox_id = $2
         AND email_id IN (SELECT email_id FROM mail_index WHERE inbox_id = $2 AND thread_id = ANY($3))",
    )
    .bind(user)
    .bind(inbox)
    .bind(threads)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(n)
}

pub async fn mark_threads_unread(db: &PgPool, user: Uuid, inbox: Uuid, threads: &[String]) -> ApiResult<()> {
    let mut tx = db.begin().await?;
    sqlx::query(
        "DELETE FROM user_reads WHERE user_id = $1 AND inbox_id = $2
         AND email_id IN (SELECT email_id FROM mail_index WHERE inbox_id = $2 AND thread_id = ANY($3))",
    )
    .bind(user)
    .bind(inbox)
    .bind(threads)
    .execute(&mut *tx)
    .await?;
    // Messages under the watermark need an explicit exception.
    sqlx::query(
        "INSERT INTO unread_exceptions (user_id, inbox_id, email_id)
         SELECT $1, m.inbox_id, m.email_id FROM mail_index m
         JOIN read_watermarks w ON w.user_id = $1 AND w.inbox_id = m.inbox_id
         WHERE m.inbox_id = $2 AND m.thread_id = ANY($3) AND m.received_at <= w.read_before AND NOT m.is_sent AND NOT m.is_draft
         ON CONFLICT DO NOTHING",
    )
    .bind(user)
    .bind(inbox)
    .bind(threads)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Which of these threads are currently read for the user (used for undo).
pub async fn read_threads(db: &PgPool, user: Uuid, inbox: Uuid, threads: &[String]) -> ApiResult<Vec<String>> {
    let rows: Vec<(String,)> = sqlx::query_as(&format!(
        "SELECT m.thread_id FROM mail_index m WHERE m.inbox_id = $2 AND m.thread_id = ANY($3) AND NOT m.is_draft
         GROUP BY m.thread_id HAVING NOT bool_or({})",
        unread_sql("$1")
    ))
    .bind(user)
    .bind(inbox)
    .bind(threads)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|(t,)| t).collect())
}

pub async fn mark_all_read(
    State(s): State<AppState>,
    user: CurrentUser,
    Json(req): Json<MarkAllReadRequest>,
) -> ApiResult<Json<ActionResult>> {
    let (inbox, _) = access::require(&s.db, &user, &req.inbox_id, Role::Viewer).await?;
    let mut tx = s.db.begin().await?;
    sqlx::query(
        "INSERT INTO read_watermarks (user_id, inbox_id, read_before) VALUES ($1, $2, now())
         ON CONFLICT (user_id, inbox_id) DO UPDATE SET read_before = now()",
    )
    .bind(user.id)
    .bind(inbox.id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM unread_exceptions WHERE user_id = $1 AND inbox_id = $2")
        .bind(user.id)
        .bind(inbox.id)
        .execute(&mut *tx)
        .await?;
    // Read rows under the watermark are now redundant.
    sqlx::query(
        "DELETE FROM user_reads r USING mail_index m WHERE r.user_id = $1 AND r.inbox_id = $2
         AND m.inbox_id = r.inbox_id AND m.email_id = r.email_id AND m.received_at <= now()",
    )
    .bind(user.id)
    .bind(inbox.id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    s.hub.read_changed(user.id, inbox.id, vec![]).await;
    Ok(Json(ActionResult { undo_token: None, message: format!("All of {} marked as read", inbox.display_name) }))
}

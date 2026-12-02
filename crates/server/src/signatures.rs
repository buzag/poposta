//! Signatures: each mailbox has exactly one signature (edited by its
//! Managers or a mail-admin); each user may keep one custom signature per
//! mailbox and choose which of the two new messages start with.

use crate::access;
use crate::admin::audit;
use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError};
use crate::AppState;
use axum::extract::{Path, State};
use axum::Json;
use poposta_api_types::{ActionResult, MySignatureUpdate, Role, SignatureSettings};

const MAX_LEN: usize = 5_000;

pub async fn get(State(s): State<AppState>, user: CurrentUser, Path(inbox_ref): Path<String>) -> ApiResult<Json<SignatureSettings>> {
    let (inbox, _) = access::require(&s.db, &user, &inbox_ref, Role::Viewer).await?;
    let (mailbox,): (String,) = sqlx::query_as("SELECT signature FROM inboxes WHERE id = $1").bind(inbox.id).fetch_one(&s.db).await?;
    let mine: Option<(bool, String)> = sqlx::query_as("SELECT use_custom, body FROM user_signatures WHERE user_id = $1 AND inbox_id = $2")
        .bind(user.id)
        .bind(inbox.id)
        .fetch_optional(&s.db)
        .await?;
    let (use_custom, custom) = mine.unwrap_or((false, String::new()));
    Ok(Json(SignatureSettings { mailbox, custom, use_custom }))
}

pub async fn put_mine(
    State(s): State<AppState>,
    user: CurrentUser,
    Path(inbox_ref): Path<String>,
    Json(req): Json<MySignatureUpdate>,
) -> ApiResult<Json<ActionResult>> {
    let (inbox, _) = access::require(&s.db, &user, &inbox_ref, Role::Viewer).await?;
    if req.custom.as_ref().is_some_and(|c| c.len() > MAX_LEN) {
        return Err(AppError::BadRequest("Signature is too long".into()));
    }
    sqlx::query(
        "INSERT INTO user_signatures (user_id, inbox_id, use_custom, body) VALUES ($1, $2, $3, COALESCE($4, ''))
         ON CONFLICT (user_id, inbox_id) DO UPDATE SET use_custom = $3, body = COALESCE($4, user_signatures.body), updated_at = now()",
    )
    .bind(user.id)
    .bind(inbox.id)
    .bind(req.use_custom)
    .bind(&req.custom)
    .execute(&s.db)
    .await?;
    if req.custom.is_some() {
        audit(&s.db, Some(user.id), Some(inbox.id), "signature.custom_saved", None, None, "web").await?;
    }
    let message = if req.use_custom { "Using your custom signature" } else { "Using the mailbox signature" };
    Ok(Json(ActionResult { undo_token: None, message: message.into() }))
}

pub fn validate_mailbox_signature(body: &str) -> ApiResult<()> {
    if body.len() > MAX_LEN {
        return Err(AppError::BadRequest("Signature is too long".into()));
    }
    Ok(())
}

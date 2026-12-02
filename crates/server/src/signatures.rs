//! Shared signature library per inbox; each user picks their own default.

use crate::access;
use crate::admin::audit;
use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError};
use crate::AppState;
use axum::extract::{Path, State};
use axum::Json;
use chrono::{DateTime, Utc};
use poposta_api_types::{ActionResult, Role, Signature, SignatureChoice, SignatureInput, SignatureList};
use uuid::Uuid;

pub async fn list(State(s): State<AppState>, user: CurrentUser, Path(inbox_ref): Path<String>) -> ApiResult<Json<SignatureList>> {
    let (inbox, _) = access::require(&s.db, &user, &inbox_ref, Role::Viewer).await?;
    let rows: Vec<(Uuid, String, String, Option<String>, DateTime<Utc>)> = sqlx::query_as(
        "SELECT s.id, s.name, s.body_html, u.name, s.updated_at FROM signatures s LEFT JOIN users u ON u.id = s.updated_by
         WHERE s.inbox_id = $1 ORDER BY lower(s.name)",
    )
    .bind(inbox.id)
    .fetch_all(&s.db)
    .await?;
    let choice: Option<(Option<Uuid>,)> = sqlx::query_as("SELECT signature_id FROM signature_choices WHERE user_id = $1 AND inbox_id = $2")
        .bind(user.id)
        .bind(inbox.id)
        .fetch_optional(&s.db)
        .await?;
    let signatures: Vec<Signature> = rows
        .into_iter()
        .map(|(id, name, body, by, at)| Signature {
            id: id.to_string(),
            inbox_id: inbox.id.to_string(),
            name,
            body,
            updated_by: by,
            updated_at: at.timestamp_millis(),
        })
        .collect();
    // No explicit choice yet: default to the first signature.
    let my_default = match choice {
        Some((c,)) => c.map(|u| u.to_string()),
        None => signatures.first().map(|s| s.id.clone()),
    };
    Ok(Json(SignatureList { signatures, my_default }))
}

fn validate(i: &SignatureInput) -> ApiResult<()> {
    if i.name.trim().is_empty() || i.name.len() > 80 {
        return Err(AppError::BadRequest("Give the signature a name".into()));
    }
    if i.body.len() > 10_000 {
        return Err(AppError::BadRequest("Signature is too long".into()));
    }
    Ok(())
}

pub async fn create(State(s): State<AppState>, user: CurrentUser, Path(inbox_ref): Path<String>, Json(i): Json<SignatureInput>) -> ApiResult<Json<ActionResult>> {
    let (inbox, _) = access::require(&s.db, &user, &inbox_ref, Role::Agent).await?;
    validate(&i)?;
    sqlx::query("INSERT INTO signatures (id, inbox_id, name, body_html, updated_by) VALUES ($1, $2, $3, $4, $5)")
        .bind(Uuid::new_v4())
        .bind(inbox.id)
        .bind(i.name.trim())
        .bind(&i.body)
        .bind(user.id)
        .execute(&s.db)
        .await?;
    audit(&s.db, Some(user.id), Some(inbox.id), "signature.created", None, Some(i.name.trim()), "web").await?;
    Ok(Json(ActionResult { undo_token: None, message: "Signature saved".into() }))
}

pub async fn update(
    State(s): State<AppState>,
    user: CurrentUser,
    Path((inbox_ref, id)): Path<(String, String)>,
    Json(i): Json<SignatureInput>,
) -> ApiResult<Json<ActionResult>> {
    let (inbox, _) = access::require(&s.db, &user, &inbox_ref, Role::Agent).await?;
    validate(&i)?;
    let id = Uuid::parse_str(&id).map_err(|_| AppError::NotFound("Signature not found".into()))?;
    let n = sqlx::query("UPDATE signatures SET name = $3, body_html = $4, updated_by = $5, updated_at = now() WHERE id = $1 AND inbox_id = $2")
        .bind(id)
        .bind(inbox.id)
        .bind(i.name.trim())
        .bind(&i.body)
        .bind(user.id)
        .execute(&s.db)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(AppError::NotFound("Signature not found".into()));
    }
    audit(&s.db, Some(user.id), Some(inbox.id), "signature.updated", None, Some(i.name.trim()), "web").await?;
    Ok(Json(ActionResult { undo_token: None, message: "Signature saved".into() }))
}

pub async fn remove(State(s): State<AppState>, user: CurrentUser, Path((inbox_ref, id)): Path<(String, String)>) -> ApiResult<Json<ActionResult>> {
    let (inbox, _) = access::require(&s.db, &user, &inbox_ref, Role::Agent).await?;
    let id = Uuid::parse_str(&id).map_err(|_| AppError::NotFound("Signature not found".into()))?;
    sqlx::query("DELETE FROM signatures WHERE id = $1 AND inbox_id = $2").bind(id).bind(inbox.id).execute(&s.db).await?;
    audit(&s.db, Some(user.id), Some(inbox.id), "signature.deleted", None, Some(&id.to_string()), "web").await?;
    Ok(Json(ActionResult { undo_token: None, message: "Signature deleted".into() }))
}

pub async fn choose(
    State(s): State<AppState>,
    user: CurrentUser,
    Path(inbox_ref): Path<String>,
    Json(c): Json<SignatureChoice>,
) -> ApiResult<Json<ActionResult>> {
    let (inbox, _) = access::require(&s.db, &user, &inbox_ref, Role::Viewer).await?;
    let sig = c.signature_id.as_deref().and_then(|v| Uuid::parse_str(v).ok());
    sqlx::query(
        "INSERT INTO signature_choices (user_id, inbox_id, signature_id) VALUES ($1, $2, $3)
         ON CONFLICT (user_id, inbox_id) DO UPDATE SET signature_id = $3",
    )
    .bind(user.id)
    .bind(inbox.id)
    .bind(sig)
    .execute(&s.db)
    .await?;
    Ok(Json(ActionResult { undo_token: None, message: "Default signature updated".into() }))
}

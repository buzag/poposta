//! Templates (canned messages), Gmail style. Each belongs to a mailbox:
//! team templates are seen by everyone in it and changed by its Users and
//! Managers (like labels); personal templates are seen and changed only by
//! the person who made them (like a custom signature). Signatures stay
//! separate: a template never carries one.

use crate::access;
use crate::admin::audit;
use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError};
use crate::AppState;
use axum::extract::{Path, State};
use axum::Json;
use chrono::{DateTime, Utc};
use poposta_api_types::{ActionResult, Role, TemplateInfo, TemplateInput, TemplateUpdate};
use poposta_core::template;
use sqlx::PgPool;
use uuid::Uuid;

/// Per mailbox for the team, and per person and mailbox for personal ones.
const MAX_COUNT: i64 = 500;

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    inbox_id: Uuid,
    owner_id: Option<Uuid>,
    name: String,
    subject: String,
    body: String,
    updated_at: DateTime<Utc>,
    updated_by: Option<Uuid>,
    editor_name: Option<String>,
    editor_email: Option<String>,
}

const SELECT: &str = "SELECT t.id, t.inbox_id, t.owner_id, t.name, t.subject, t.body, t.updated_at, t.updated_by,
        u.name AS editor_name, u.email AS editor_email
   FROM templates t LEFT JOIN users u ON u.id = t.updated_by";

fn may_edit(owner: Option<Uuid>, user: &CurrentUser, role: Role) -> bool {
    match owner {
        Some(o) => o == user.id,
        None => role.can_organize(),
    }
}

fn to_info(r: Row, user: &CurrentUser, role: Role) -> TemplateInfo {
    TemplateInfo {
        id: r.id.to_string(),
        inbox_id: r.inbox_id.to_string(),
        personal: r.owner_id.is_some(),
        can_edit: may_edit(r.owner_id, user, role),
        name: r.name,
        subject: r.subject,
        body: r.body,
        updated_at: r.updated_at.timestamp_millis(),
        updated_by: match (r.updated_by, r.editor_name, r.editor_email) {
            (Some(id), Some(n), Some(e)) => Some(access::person(id, &n, &e)),
            _ => None,
        },
    }
}

fn via(user: &CurrentUser) -> &'static str {
    if user.is_bot {
        "api"
    } else {
        "web"
    }
}

/// The team's templates and my own for a mailbox, by name.
pub async fn list_for(db: &PgPool, user: &CurrentUser, inbox_ref: &str) -> ApiResult<Vec<TemplateInfo>> {
    let (inbox, role) = access::require(db, user, inbox_ref, Role::Viewer).await?;
    let rows: Vec<Row> = sqlx::query_as(&format!(
        "{SELECT} WHERE t.inbox_id = $1 AND (t.owner_id IS NULL OR t.owner_id = $2) ORDER BY lower(t.name), t.owner_id NULLS FIRST"
    ))
    .bind(inbox.id)
    .bind(user.id)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|r| to_info(r, user, role)).collect())
}

/// A template this user can see, with their role in its mailbox. Someone
/// else's personal template is "not found", not "forbidden".
async fn load(db: &PgPool, user: &CurrentUser, id: &str) -> ApiResult<(Row, access::InboxRow, Role)> {
    let missing = || AppError::NotFound("Template not found".into());
    let uid = Uuid::parse_str(id.trim()).map_err(|_| missing())?;
    let row: Row = sqlx::query_as(&format!("{SELECT} WHERE t.id = $1")).bind(uid).fetch_optional(db).await?.ok_or_else(missing)?;
    if row.owner_id.is_some_and(|o| o != user.id) {
        return Err(missing());
    }
    let (inbox, role) = access::require(db, user, &row.inbox_id.to_string(), Role::Viewer).await?;
    Ok((row, inbox, role))
}

pub async fn get_one(db: &PgPool, user: &CurrentUser, id: &str) -> ApiResult<TemplateInfo> {
    let (row, _, role) = load(db, user, id).await?;
    Ok(to_info(row, user, role))
}

fn clean_body(body: &str) -> ApiResult<String> {
    if body.len() > template::MAX_BODY {
        return Err(AppError::BadRequest("The template is too long".into()));
    }
    Ok(crate::html::clean_compose(body))
}

fn duplicate(res: Result<sqlx::postgres::PgQueryResult, sqlx::Error>, name: &str) -> ApiResult<()> {
    if let Err(sqlx::Error::Database(e)) = &res {
        if e.is_unique_violation() {
            return Err(AppError::Conflict(format!("There is already a template called \"{name}\"")));
        }
    }
    res?;
    Ok(())
}

pub async fn create_in(db: &PgPool, user: &CurrentUser, inbox_ref: &str, req: TemplateInput) -> ApiResult<TemplateInfo> {
    let (inbox, role) = access::require(db, user, inbox_ref, Role::Viewer).await?;
    if !req.personal && !role.can_organize() {
        return Err(AppError::Forbidden("Team templates need the User role; save it as a personal template instead".into()));
    }
    let name = template::clean_name(&req.name).map_err(|e| AppError::BadRequest(e.into()))?;
    let subject = template::clean_subject(&req.subject).map_err(|e| AppError::BadRequest(e.into()))?;
    let body = clean_body(&req.body)?;
    if subject.is_empty() && template::is_blank_html(&body) {
        return Err(AppError::BadRequest("The template is empty: write a subject or some text first".into()));
    }
    let owner = req.personal.then_some(user.id);
    let (count,): (i64,) = sqlx::query_as("SELECT count(*) FROM templates WHERE inbox_id = $1 AND owner_id IS NOT DISTINCT FROM $2")
        .bind(inbox.id)
        .bind(owner)
        .fetch_one(db)
        .await?;
    if count >= MAX_COUNT {
        return Err(AppError::Conflict(format!("There are already {MAX_COUNT} templates here; delete some first")));
    }
    let id = Uuid::new_v4();
    let res = sqlx::query(
        "INSERT INTO templates (id, inbox_id, owner_id, name, subject, body, created_by, updated_by) VALUES ($1, $2, $3, $4, $5, $6, $7, $7)",
    )
    .bind(id)
    .bind(inbox.id)
    .bind(owner)
    .bind(&name)
    .bind(&subject)
    .bind(&body)
    .bind(user.id)
    .execute(db)
    .await;
    duplicate(res, &name)?;
    // Personal templates stay out of the audit log: it feeds the team's
    // activity panel.
    if owner.is_none() {
        audit(db, Some(user.id), Some(inbox.id), "template.created", None, Some(&name), via(user)).await?;
    }
    get_one(db, user, &id.to_string()).await
}

pub async fn update_one(db: &PgPool, user: &CurrentUser, id: &str, req: TemplateUpdate) -> ApiResult<TemplateInfo> {
    let (row, inbox, role) = load(db, user, id).await?;
    if !may_edit(row.owner_id, user, role) {
        return Err(AppError::Forbidden("Changing team templates needs the User role".into()));
    }
    let name = match &req.name {
        Some(n) => template::clean_name(n).map_err(|e| AppError::BadRequest(e.into()))?,
        None => row.name.clone(),
    };
    let subject = match &req.subject {
        Some(s) => template::clean_subject(s).map_err(|e| AppError::BadRequest(e.into()))?,
        None => row.subject.clone(),
    };
    let body = match &req.body {
        Some(b) => clean_body(b)?,
        None => row.body.clone(),
    };
    if subject.is_empty() && template::is_blank_html(&body) {
        return Err(AppError::BadRequest("A template needs a subject or some text".into()));
    }
    let res = sqlx::query("UPDATE templates SET name = $2, subject = $3, body = $4, updated_by = $5, updated_at = now() WHERE id = $1")
        .bind(row.id)
        .bind(&name)
        .bind(&subject)
        .bind(&body)
        .bind(user.id)
        .execute(db)
        .await;
    duplicate(res, &name)?;
    if row.owner_id.is_none() {
        let detail = if name != row.name { format!("{} → {name}", row.name) } else { name.clone() };
        audit(db, Some(user.id), Some(inbox.id), "template.updated", None, Some(&detail), via(user)).await?;
    }
    get_one(db, user, id).await
}

pub async fn delete_one(db: &PgPool, user: &CurrentUser, id: &str) -> ApiResult<ActionResult> {
    let (row, inbox, role) = load(db, user, id).await?;
    if !may_edit(row.owner_id, user, role) {
        return Err(AppError::Forbidden("Deleting team templates needs the User role".into()));
    }
    sqlx::query("DELETE FROM templates WHERE id = $1").bind(row.id).execute(db).await?;
    if row.owner_id.is_none() {
        audit(db, Some(user.id), Some(inbox.id), "template.deleted", None, Some(&row.name), via(user)).await?;
    }
    Ok(ActionResult { undo_token: None, message: format!("Template \"{}\" deleted", row.name) })
}

/// GET /api/v1/inboxes/{inbox}/templates
pub async fn list(State(s): State<AppState>, user: CurrentUser, Path(inbox): Path<String>) -> ApiResult<Json<Vec<TemplateInfo>>> {
    Ok(Json(list_for(&s.db, &user, &inbox).await?))
}

/// POST /api/v1/inboxes/{inbox}/templates
pub async fn create(
    State(s): State<AppState>,
    user: CurrentUser,
    Path(inbox): Path<String>,
    Json(req): Json<TemplateInput>,
) -> ApiResult<Json<TemplateInfo>> {
    Ok(Json(create_in(&s.db, &user, &inbox, req).await?))
}

/// GET /api/v1/templates/{id}
pub async fn get(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<TemplateInfo>> {
    Ok(Json(get_one(&s.db, &user, &id).await?))
}

/// PUT /api/v1/templates/{id}
pub async fn update(
    State(s): State<AppState>,
    user: CurrentUser,
    Path(id): Path<String>,
    Json(req): Json<TemplateUpdate>,
) -> ApiResult<Json<TemplateInfo>> {
    Ok(Json(update_one(&s.db, &user, &id, req).await?))
}

/// DELETE /api/v1/templates/{id}
pub async fn delete(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<ActionResult>> {
    Ok(Json(delete_one(&s.db, &user, &id).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn me(id: Uuid) -> CurrentUser {
        CurrentUser { id, email: "a@x.co".into(), name: "A".into(), is_admin: false, session_id: String::new(), is_bot: false, scopes: vec![] }
    }

    #[test]
    fn who_may_edit() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        // Team templates: Users and Managers, like labels.
        assert!(!may_edit(None, &me(a), Role::Viewer));
        assert!(!may_edit(None, &me(a), Role::Drafter));
        assert!(may_edit(None, &me(a), Role::User));
        assert!(may_edit(None, &me(a), Role::Manager));
        // Personal templates: only their owner, whatever the role.
        assert!(may_edit(Some(a), &me(a), Role::Viewer));
        assert!(!may_edit(Some(b), &me(a), Role::Manager));
    }
}

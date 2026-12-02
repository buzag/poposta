//! Bots: users without a sign-in that reach the API with one key.
//!
//! A bot is a row in `users` (kind = 'bot'), so memberships, drafts, read
//! state and the audit log work for it exactly as for people. Its key is
//! stored only as a sha256 hash. Who may manage a bot (rename, expiry,
//! make or delete its key): PoPosta admins, and Managers of every mailbox
//! the bot is in. That way a key never gives its holder more than the
//! mailboxes they already manage.

use crate::access;
use crate::admin::audit;
use crate::auth::{hash_token, random_token, CurrentUser};
use crate::error::{ApiResult, AppError};
use crate::AppState;
use axum::extract::{Path, State};
use axum::Json;
use chrono::{DateTime, TimeZone, Utc};
use poposta_api_types::*;
use sqlx::PgPool;
use std::collections::HashSet;
use uuid::Uuid;

pub const KEY_PREFIX: &str = "ppb_";
/// Reserved domain (RFC 2606) for bots' internal addresses.
const BOT_DOMAIN: &str = "bots.poposta.invalid";

/// Resolves a bot key to the bot. Unknown, deleted or expired keys get 401.
pub async fn authenticate(db: &PgPool, key: &str) -> ApiResult<CurrentUser> {
    if !key.starts_with(KEY_PREFIX) {
        return Err(AppError::Unauthorized);
    }
    let row: Option<(Uuid, String, String, bool)> = sqlx::query_as(
        "SELECT u.id, u.email, u.name, COALESCE(b.last_used_at < now() - interval '1 minute', true)
         FROM bots b JOIN users u ON u.id = b.id
         WHERE b.key_hash = $1 AND (b.expires_at IS NULL OR b.expires_at > now())",
    )
    .bind(hash_token(key))
    .fetch_optional(db)
    .await?;
    let (id, email, name, stale) = row.ok_or(AppError::Unauthorized)?;
    if stale {
        // "Last used", written at most once a minute.
        sqlx::query("UPDATE bots SET last_used_at = now() WHERE id = $1").bind(id).execute(db).await?;
    }
    Ok(CurrentUser { id, email, name, is_admin: false, session_id: String::new(), is_bot: true })
}

/// Bots can't be Managers: managing people stays with people.
pub async fn check_role(db: &PgPool, user: Uuid, role: Role) -> ApiResult<()> {
    if role == Role::Manager && is_bot(db, user).await? {
        return Err(AppError::BadRequest("A bot can be Viewer, Drafter or User, not Manager".into()));
    }
    Ok(())
}

async fn is_bot(db: &PgPool, user: Uuid) -> ApiResult<bool> {
    let r: Option<(bool,)> = sqlx::query_as("SELECT kind = 'bot' FROM users WHERE id = $1").bind(user).fetch_optional(db).await?;
    Ok(r.is_some_and(|r| r.0))
}

fn require_person(user: &CurrentUser) -> ApiResult<()> {
    if user.is_bot {
        return Err(AppError::Forbidden("Bots can't manage bots".into()));
    }
    Ok(())
}

/// Mailboxes the user manages; None = all (PoPosta admin).
async fn managed(s: &AppState, user: &CurrentUser) -> ApiResult<Option<HashSet<Uuid>>> {
    if user.is_admin {
        return Ok(None);
    }
    Ok(Some(
        access::my_inboxes(&s.db, user.id)
            .await?
            .into_iter()
            .filter(|(_, r)| r.can_manage_members())
            .map(|(i, _)| i.id)
            .collect(),
    ))
}

struct BotRow {
    id: Uuid,
    name: String,
    created_at: DateTime<Utc>,
    created_by_id: Option<Uuid>,
    created_by: Option<String>,
    expires_at: Option<DateTime<Utc>>,
    key_prefix: Option<String>,
    key_created_at: Option<DateTime<Utc>>,
    key_created_by: Option<String>,
    last_used_at: Option<DateTime<Utc>>,
}

type RawBot = (
    Uuid, String, DateTime<Utc>, Option<Uuid>, Option<String>, Option<DateTime<Utc>>,
    Option<String>, Option<DateTime<Utc>>, Option<String>, Option<DateTime<Utc>>,
);

async fn load_rows(db: &PgPool, only: Option<Uuid>) -> ApiResult<Vec<BotRow>> {
    let rows: Vec<RawBot> = sqlx::query_as(
        "SELECT u.id, u.name, b.created_at, b.created_by, c.name, b.expires_at, b.key_prefix, b.key_created_at, k.name, b.last_used_at
         FROM bots b JOIN users u ON u.id = b.id
         LEFT JOIN users c ON c.id = b.created_by LEFT JOIN users k ON k.id = b.key_created_by
         WHERE ($1::uuid IS NULL OR b.id = $1) ORDER BY lower(u.name)",
    )
    .bind(only)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| BotRow {
            id: r.0,
            name: r.1,
            created_at: r.2,
            created_by_id: r.3,
            created_by: r.4,
            expires_at: r.5,
            key_prefix: r.6,
            key_created_at: r.7,
            key_created_by: r.8,
            last_used_at: r.9,
        })
        .collect())
}

/// (inbox id, slug, display name, role) for every membership of these bots.
async fn memberships(db: &PgPool) -> ApiResult<Vec<(Uuid, Uuid, String, String, String)>> {
    Ok(sqlx::query_as(
        "SELECT m.principal_id, i.id, i.slug, i.display_name, m.role FROM memberships m
         JOIN inboxes i ON i.id = m.inbox_id JOIN users u ON u.id = m.principal_id
         WHERE u.kind = 'bot' ORDER BY i.display_name",
    )
    .fetch_all(db)
    .await?)
}

/// The bots this user may see, with whether they may manage each.
async fn visible(s: &AppState, user: &CurrentUser, only: Option<Uuid>) -> ApiResult<Vec<BotInfo>> {
    let managed = managed(s, user).await?;
    let ms = memberships(&s.db).await?;
    let now = Utc::now();
    let mut out = Vec::new();
    for b in load_rows(&s.db, only).await? {
        let mine: Vec<_> = ms.iter().filter(|m| m.0 == b.id).collect();
        let (see, manage) = match &managed {
            None => (true, true),
            Some(set) => {
                let created = b.created_by_id == Some(user.id);
                let any = mine.iter().any(|m| set.contains(&m.1));
                let all = mine.iter().all(|m| set.contains(&m.1));
                (any || created, if mine.is_empty() { created } else { all })
            }
        };
        if !see {
            continue;
        }
        out.push(BotInfo {
            id: b.id.to_string(),
            name: b.name,
            created_at: b.created_at.timestamp_millis(),
            created_by: b.created_by,
            expires_at: b.expires_at.map(|t| t.timestamp_millis()),
            expired: b.expires_at.is_some_and(|t| t <= now),
            key: b.key_prefix.map(|prefix| BotKeyInfo {
                prefix,
                created_at: b.key_created_at.map(|t| t.timestamp_millis()).unwrap_or_default(),
                created_by: b.key_created_by,
                last_used: b.last_used_at.map(|t| t.timestamp_millis()),
            }),
            memberships: mine
                .iter()
                .map(|m| UserMembership { inbox_slug: m.2.clone(), inbox_name: m.3.clone(), role: Role::parse(&m.4).unwrap_or(Role::Viewer) })
                .collect(),
            can_manage: manage,
        });
    }
    Ok(out)
}

fn bot_id(raw: &str) -> ApiResult<Uuid> {
    Uuid::parse_str(raw).map_err(|_| AppError::NotFound("Bot not found".into()))
}

async fn one(s: &AppState, user: &CurrentUser, id: Uuid) -> ApiResult<BotInfo> {
    visible(s, user, Some(id)).await?.into_iter().next().ok_or_else(|| AppError::NotFound("Bot not found".into()))
}

async fn manageable(s: &AppState, user: &CurrentUser, id: Uuid) -> ApiResult<BotInfo> {
    let b = one(s, user, id).await?;
    if !b.can_manage {
        return Err(AppError::Forbidden(
            "This bot is also in mailboxes you don't manage; ask a PoPosta admin or those mailboxes' Managers".into(),
        ));
    }
    Ok(b)
}

fn clean_name(name: &str) -> ApiResult<String> {
    let n = name.trim();
    if n.is_empty() {
        return Err(AppError::BadRequest("Give the bot a name".into()));
    }
    if n.chars().count() > 80 {
        return Err(AppError::BadRequest("Keep the name under 80 characters".into()));
    }
    Ok(n.to_string())
}

fn expiry(ms: Option<i64>) -> ApiResult<Option<DateTime<Utc>>> {
    match ms {
        None => Ok(None),
        Some(ms) => Utc.timestamp_millis_opt(ms).single().map(Some).ok_or_else(|| AppError::BadRequest("Invalid expiry date".into())),
    }
}

/// Makes a new key (replacing any old one) and returns it in clear, once.
async fn issue_key(db: &PgPool, bot: Uuid, by: Uuid) -> ApiResult<String> {
    let key = format!("{KEY_PREFIX}{}", random_token());
    let prefix: String = key.chars().take(KEY_PREFIX.len() + 8).collect();
    sqlx::query(
        "UPDATE bots SET key_hash = $2, key_prefix = $3, key_created_at = now(), key_created_by = $4, last_used_at = NULL WHERE id = $1",
    )
    .bind(bot)
    .bind(hash_token(&key))
    .bind(prefix)
    .bind(by)
    .execute(db)
    .await?;
    Ok(key)
}

/// Sets or removes one mailbox role of a bot. Needs Manager of that mailbox.
async fn set_membership(s: &AppState, user: &CurrentUser, bot: Uuid, m: &UserMembershipUpdate) -> ApiResult<String> {
    let inbox = access::inbox(&s.db, &m.inbox_id).await?;
    let allowed = match managed(s, user).await? {
        None => true,
        Some(set) => set.contains(&inbox.id),
    };
    if !allowed {
        return Err(AppError::Forbidden(format!("You don't manage {}", inbox.display_name)));
    }
    match m.role {
        Some(Role::Manager) => return Err(AppError::BadRequest("A bot can be Viewer, Drafter or User, not Manager".into())),
        Some(role) => {
            sqlx::query(
                "INSERT INTO memberships (principal_id, inbox_id, role) VALUES ($1, $2, $3)
                 ON CONFLICT (principal_id, inbox_id) DO UPDATE SET role = $3",
            )
            .bind(bot)
            .bind(inbox.id)
            .bind(role.as_str())
            .execute(&s.db)
            .await?;
        }
        None => {
            sqlx::query("DELETE FROM memberships WHERE principal_id = $1 AND inbox_id = $2").bind(bot).bind(inbox.id).execute(&s.db).await?;
        }
    }
    let (name,): (String,) = sqlx::query_as("SELECT name FROM users WHERE id = $1").bind(bot).fetch_one(&s.db).await?;
    let what = m.role.map(|r| r.as_str()).unwrap_or("removed");
    audit(&s.db, Some(user.id), Some(inbox.id), "member.role_changed", None, Some(&format!("bot {name}: {what}")), "web").await?;
    Ok(match m.role {
        Some(r) => format!("{name} is now {} in {}", r.label(), inbox.display_name),
        None => format!("{name} removed from {}", inbox.display_name),
    })
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

pub async fn list(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<Vec<BotInfo>>> {
    require_person(&user)?;
    if managed(&s, &user).await?.is_some_and(|m| m.is_empty()) {
        return Err(AppError::Forbidden("Manager role or PoPosta admin rights required".into()));
    }
    Ok(Json(visible(&s, &user, None).await?))
}

pub async fn get(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<BotInfo>> {
    require_person(&user)?;
    Ok(Json(one(&s, &user, bot_id(&id)?).await?))
}

pub async fn create(State(s): State<AppState>, user: CurrentUser, Json(req): Json<BotInput>) -> ApiResult<Json<BotKeyIssued>> {
    require_person(&user)?;
    let managed = managed(&s, &user).await?;
    if managed.as_ref().is_some_and(|m| m.is_empty()) {
        return Err(AppError::Forbidden("Manager role or PoPosta admin rights required".into()));
    }
    let name = clean_name(&req.name)?;
    let expires = expiry(req.expires_at)?;
    let id = Uuid::new_v4();
    let email = format!("bot-{}@{BOT_DOMAIN}", id.simple());
    let mut tx = s.db.begin().await?;
    sqlx::query("INSERT INTO users (id, oidc_issuer, oidc_subject, email, name, kind) VALUES ($1, 'poposta:bot', $2, $3, $4, 'bot')")
        .bind(id)
        .bind(id.to_string())
        .bind(&email)
        .bind(&name)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO bots (id, created_by, expires_at) VALUES ($1, $2, $3)").bind(id).bind(user.id).bind(expires).execute(&mut *tx).await?;
    tx.commit().await?;
    audit(&s.db, Some(user.id), None, "bot.created", None, Some(&name), "web").await?;
    for m in req.memberships.iter().filter(|m| m.role.is_some()) {
        if let Err(e) = set_membership(&s, &user, id, m).await {
            // All or nothing: a half-made bot is just confusing.
            sqlx::query("DELETE FROM users WHERE id = $1").bind(id).execute(&s.db).await?;
            return Err(e);
        }
    }
    let key = issue_key(&s.db, id, user.id).await?;
    Ok(Json(BotKeyIssued { bot: one(&s, &user, id).await?, key }))
}

pub async fn update(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>, Json(req): Json<BotInput>) -> ApiResult<Json<BotInfo>> {
    require_person(&user)?;
    let id = bot_id(&id)?;
    manageable(&s, &user, id).await?;
    let name = clean_name(&req.name)?;
    let expires = expiry(req.expires_at)?;
    sqlx::query("UPDATE users SET name = $2 WHERE id = $1 AND kind = 'bot'").bind(id).bind(&name).execute(&s.db).await?;
    sqlx::query("UPDATE bots SET expires_at = $2 WHERE id = $1").bind(id).bind(expires).execute(&s.db).await?;
    let when = expires.map(|t| t.format("%Y-%m-%d").to_string()).unwrap_or_else(|| "never".into());
    audit(&s.db, Some(user.id), None, "bot.updated", None, Some(&format!("{name}, expires {when}")), "web").await?;
    Ok(Json(one(&s, &user, id).await?))
}

pub async fn delete(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<ActionResult>> {
    require_person(&user)?;
    let id = bot_id(&id)?;
    let b = manageable(&s, &user, id).await?;
    sqlx::query("DELETE FROM users WHERE id = $1 AND kind = 'bot'").bind(id).execute(&s.db).await?;
    audit(&s.db, Some(user.id), None, "bot.deleted", None, Some(&b.name), "web").await?;
    Ok(Json(ActionResult { undo_token: None, message: format!("{} deleted", b.name) }))
}

pub async fn regenerate_key(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<BotKeyIssued>> {
    require_person(&user)?;
    let id = bot_id(&id)?;
    let b = manageable(&s, &user, id).await?;
    let key = issue_key(&s.db, id, user.id).await?;
    audit(&s.db, Some(user.id), None, "bot.key_generated", None, Some(&b.name), "web").await?;
    Ok(Json(BotKeyIssued { bot: one(&s, &user, id).await?, key }))
}

pub async fn delete_key(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<BotInfo>> {
    require_person(&user)?;
    let id = bot_id(&id)?;
    let b = manageable(&s, &user, id).await?;
    sqlx::query("UPDATE bots SET key_hash = NULL, key_prefix = NULL, key_created_at = NULL, key_created_by = NULL, last_used_at = NULL WHERE id = $1")
        .bind(id)
        .execute(&s.db)
        .await?;
    audit(&s.db, Some(user.id), None, "bot.key_deleted", None, Some(&b.name), "web").await?;
    Ok(Json(one(&s, &user, id).await?))
}

pub async fn membership(
    State(s): State<AppState>,
    user: CurrentUser,
    Path(id): Path<String>,
    Json(req): Json<UserMembershipUpdate>,
) -> ApiResult<Json<ActionResult>> {
    require_person(&user)?;
    let id = bot_id(&id)?;
    one(&s, &user, id).await?;
    let message = set_membership(&s, &user, id, &req).await?;
    Ok(Json(ActionResult { undo_token: None, message }))
}

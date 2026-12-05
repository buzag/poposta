//! Bots: users without a sign-in that reach the API with one key.
//!
//! A bot is a row in `users` (kind = 'bot') with exactly one membership: the
//! mailbox it was created in. Memberships, drafts, read state and the audit
//! log work for it exactly as for people. Its key is stored only as a sha256
//! hash. The key and its expiry are made together and can't be changed
//! afterwards; a new key (with a new expiry) replaces the old one. PoPosta
//! admins and the mailbox's Managers manage its bots.

use crate::access;
use crate::admin::{audit, require_manager};
use crate::auth::{hash_token, random_token, CurrentUser};
use crate::error::{ApiResult, AppError};
use crate::AppState;
use axum::extract::{Path, State};
use axum::Json;
use chrono::{DateTime, TimeZone, Utc};
use poposta_api_types::*;
use sqlx::PgPool;
use uuid::Uuid;

pub const KEY_PREFIX: &str = "ppb_";
/// Reserved domain (RFC 2606) for bots' internal addresses.
pub const BOT_DOMAIN: &str = "bots.poposta.invalid";

/// Resolves a bot key to the bot. Unknown, revoked or expired keys get 401.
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
    Ok(CurrentUser { id, email, name, is_admin: false, session_id: String::new(), is_bot: true, admin_key: false })
}

pub async fn is_bot(db: &PgPool, user: Uuid) -> ApiResult<bool> {
    let r: Option<(bool,)> = sqlx::query_as("SELECT kind = 'bot' FROM users WHERE id = $1").bind(user).fetch_optional(db).await?;
    Ok(r.is_some_and(|r| r.0))
}

/// Bots can't be Managers: managing people stays with people.
pub async fn check_role(db: &PgPool, user: Uuid, role: Role) -> ApiResult<()> {
    if role == Role::Manager && is_bot(db, user).await? {
        return Err(AppError::BadRequest("A bot can be Viewer, Drafter or User, not Manager".into()));
    }
    Ok(())
}

/// Bots belong to the mailbox they were made in.
pub fn one_mailbox() -> AppError {
    AppError::BadRequest("A bot belongs to the one mailbox it was created in".into())
}

fn require_person(user: &CurrentUser) -> ApiResult<()> {
    if user.is_bot {
        return Err(AppError::Forbidden("Bots can't manage bots".into()));
    }
    Ok(())
}

type RawBot = (
    Uuid, String, String, Uuid, String, String, String, Option<String>, DateTime<Utc>, Option<String>,
    Option<String>, Option<DateTime<Utc>>, Option<String>, Option<DateTime<Utc>>, Option<DateTime<Utc>>,
);

async fn load(db: &PgPool, id: Uuid) -> ApiResult<BotInfo> {
    let r: RawBot = sqlx::query_as(
        "SELECT u.id, u.name, u.email, i.id, i.slug, i.display_name, i.address, m.role, b.created_at, c.name,
                b.key_prefix, b.key_created_at, k.name, b.expires_at, b.last_used_at
         FROM bots b JOIN users u ON u.id = b.id JOIN inboxes i ON i.id = b.inbox_id
         LEFT JOIN memberships m ON m.principal_id = b.id AND m.inbox_id = b.inbox_id
         LEFT JOIN users c ON c.id = b.created_by LEFT JOIN users k ON k.id = b.key_created_by
         WHERE b.id = $1",
    )
    .bind(id)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| AppError::NotFound("Bot not found".into()))?;
    let now = Utc::now();
    Ok(BotInfo {
        id: r.0.to_string(),
        name: r.1,
        email: r.2,
        inbox_id: r.3.to_string(),
        inbox_slug: r.4,
        inbox_name: r.5,
        inbox_address: r.6,
        role: r.7.as_deref().and_then(Role::parse).unwrap_or(Role::Viewer),
        created_at: r.8.timestamp_millis(),
        created_by: r.9,
        key: r.10.map(|prefix| BotKeyInfo {
            prefix,
            created_at: r.11.map(|t| t.timestamp_millis()).unwrap_or_default(),
            created_by: r.12,
            expires_at: r.13.map(|t| t.timestamp_millis()),
            expired: r.13.is_some_and(|t| t <= now),
            last_used: r.14.map(|t| t.timestamp_millis()),
        }),
    })
}

/// The bot, if the user is a PoPosta admin or a Manager of its mailbox.
async fn managed(s: &AppState, user: &CurrentUser, raw: &str) -> ApiResult<BotInfo> {
    require_person(user)?;
    let id = Uuid::parse_str(raw).map_err(|_| AppError::NotFound("Bot not found".into()))?;
    let bot = load(&s.db, id).await?;
    if !user.is_admin && !access::role_in(&s.db, user.id, bot.inbox_id.parse().unwrap_or_default()).await?.is_some_and(|r| r.can_manage_members()) {
        return Err(AppError::NotFound("Bot not found".into()));
    }
    Ok(bot)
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
    let Some(ms) = ms else { return Ok(None) };
    let t = Utc.timestamp_millis_opt(ms).single().ok_or_else(|| AppError::BadRequest("Invalid expiry date".into()))?;
    if t <= Utc::now() {
        return Err(AppError::BadRequest("Pick an expiry date in the future".into()));
    }
    Ok(Some(t))
}

/// Makes a new key with its expiry (replacing any old key) and returns it
/// in clear, once, with a ready-to-paste prompt for an AI assistant.
async fn issue(s: &AppState, id: Uuid, by: Uuid, expires: Option<DateTime<Utc>>) -> ApiResult<BotKeyIssued> {
    let key = format!("{KEY_PREFIX}{}", random_token());
    let prefix: String = key.chars().take(KEY_PREFIX.len() + 8).collect();
    sqlx::query(
        "UPDATE bots SET key_hash = $2, key_prefix = $3, key_created_at = now(), key_created_by = $4, expires_at = $5, last_used_at = NULL
         WHERE id = $1",
    )
    .bind(id)
    .bind(hash_token(&key))
    .bind(prefix)
    .bind(by)
    .bind(expires)
    .execute(&s.db)
    .await?;
    let bot = load(&s.db, id).await?;
    let until = match expires {
        Some(t) => format!("stops working on {}", t.format("%Y-%m-%d")),
        None => "doesn't expire".to_string(),
    };
    let prompt = bot_prompt(&s.cfg.public_url, &bot.name, &bot.inbox_slug, &bot.inbox_address, Some(bot.role), &key, &until);
    Ok(BotKeyIssued { bot, key, prompt })
}

/// Deletes a bot: its key, membership and own drafts go with it.
pub async fn remove(s: &AppState, by: &CurrentUser, id: Uuid) -> ApiResult<String> {
    let bot = load(&s.db, id).await?;
    sqlx::query("DELETE FROM users WHERE id = $1 AND kind = 'bot'").bind(id).execute(&s.db).await?;
    let inbox: Uuid = bot.inbox_id.parse().unwrap_or_default();
    audit(&s.db, Some(by.id), Some(inbox), "bot.deleted", None, Some(&bot.name), "web").await?;
    Ok(format!("{} deleted", bot.name))
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// A new bot in this mailbox, with its first key.
pub async fn create(State(s): State<AppState>, user: CurrentUser, Path(inbox_ref): Path<String>, Json(req): Json<BotCreate>) -> ApiResult<Json<BotKeyIssued>> {
    require_person(&user)?;
    let inbox = require_manager(&s, &user, &inbox_ref).await?;
    if !Role::BOT.contains(&req.role) {
        return Err(AppError::BadRequest("A bot can be Viewer, Drafter or User, not Manager".into()));
    }
    let name = clean_name(&req.name)?;
    let expires = expiry(req.expires_at)?;
    let id = Uuid::new_v4();
    let mut tx = s.db.begin().await?;
    sqlx::query("INSERT INTO users (id, oidc_issuer, oidc_subject, email, name, kind) VALUES ($1, 'poposta:bot', $2, $3, $4, 'bot')")
        .bind(id)
        .bind(id.to_string())
        .bind(format!("bot-{}@{BOT_DOMAIN}", id.simple()))
        .bind(&name)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO bots (id, created_by, inbox_id) VALUES ($1, $2, $3)").bind(id).bind(user.id).bind(inbox.id).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO memberships (principal_id, inbox_id, role) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(inbox.id)
        .bind(req.role.as_str())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    audit(&s.db, Some(user.id), Some(inbox.id), "bot.created", None, Some(&format!("{name} as {}", req.role.as_str())), "web").await?;
    Ok(Json(issue(&s, id, user.id, expires).await?))
}

pub async fn get(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<BotInfo>> {
    Ok(Json(managed(&s, &user, &id).await?))
}

pub async fn rename(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>, Json(req): Json<BotRename>) -> ApiResult<Json<BotInfo>> {
    let bot = managed(&s, &user, &id).await?;
    let name = clean_name(&req.name)?;
    let bid: Uuid = bot.id.parse().unwrap_or_default();
    sqlx::query("UPDATE users SET name = $2 WHERE id = $1 AND kind = 'bot'").bind(bid).bind(&name).execute(&s.db).await?;
    audit(&s.db, Some(user.id), bot.inbox_id.parse().ok(), "bot.renamed", None, Some(&format!("{} → {name}", bot.name)), "web").await?;
    Ok(Json(load(&s.db, bid).await?))
}

pub async fn delete(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<ActionResult>> {
    let bot = managed(&s, &user, &id).await?;
    let message = remove(&s, &user, bot.id.parse().unwrap_or_default()).await?;
    Ok(Json(ActionResult { undo_token: None, message }))
}

/// A new key with a new expiry; the old key stops working at once.
pub async fn new_key(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>, Json(req): Json<BotKeyRequest>) -> ApiResult<Json<BotKeyIssued>> {
    let bot = managed(&s, &user, &id).await?;
    let expires = expiry(req.expires_at)?;
    let issued = issue(&s, bot.id.parse().unwrap_or_default(), user.id, expires).await?;
    let until = expires.map(|t| t.format("%Y-%m-%d").to_string()).unwrap_or_else(|| "never".into());
    audit(&s.db, Some(user.id), bot.inbox_id.parse().ok(), "bot.key_generated", None, Some(&format!("{}, expires {until}", bot.name)), "web").await?;
    Ok(Json(issued))
}

pub async fn revoke_key(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<BotInfo>> {
    let bot = managed(&s, &user, &id).await?;
    let bid: Uuid = bot.id.parse().unwrap_or_default();
    sqlx::query(
        "UPDATE bots SET key_hash = NULL, key_prefix = NULL, key_created_at = NULL, key_created_by = NULL, expires_at = NULL, last_used_at = NULL
         WHERE id = $1",
    )
    .bind(bid)
    .execute(&s.db)
    .await?;
    audit(&s.db, Some(user.id), bot.inbox_id.parse().ok(), "bot.key_revoked", None, Some(&bot.name), "web").await?;
    Ok(Json(load(&s.db, bid).await?))
}

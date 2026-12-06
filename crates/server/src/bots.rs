//! Bots and API keys: users without a sign-in that reach the API and the
//! MCP server with one key, and act under their own name.
//!
//! A bot is a row in `users` (kind = 'bot') plus a row in `bots`. Its access:
//! - a role in every mailbox (`all_mailboxes_role`, new mailboxes included),
//! - roles in chosen mailboxes (memberships; they win over the above),
//! - admin permissions (`admin_scopes`, see `BotScope`); "admin" is all of them.
//!
//! Drafts, read state and the audit log work for it exactly as for people.
//! Its key is stored only as a sha256 hash. The key and its expiry are made
//! together and can't be changed afterwards; a new key replaces the old one.
//! Only PoPosta admins manage bots (people, or bots with full admin rights).
//! Keys start with "ppb_"; older admin keys ("ppa_") became bots with full
//! admin rights and keep working.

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
use uuid::Uuid;

pub const KEY_PREFIX: &str = "ppb_";
/// Admin keys made before bots had permissions.
const OLD_ADMIN_PREFIX: &str = "ppa_";
/// Reserved domain (RFC 2606) for bots' internal addresses.
pub const BOT_DOMAIN: &str = "bots.poposta.invalid";

fn parse_scopes(raw: &[String]) -> Vec<BotScope> {
    let mut v: Vec<BotScope> = raw.iter().filter_map(|s| BotScope::parse(s)).collect();
    v.sort();
    v.dedup();
    v
}

/// Resolves a key to its bot. Unknown, revoked or expired keys get 401.
pub async fn authenticate(db: &PgPool, key: &str) -> ApiResult<CurrentUser> {
    if !key.starts_with(KEY_PREFIX) && !key.starts_with(OLD_ADMIN_PREFIX) {
        return Err(AppError::Unauthorized);
    }
    let row: Option<(Uuid, String, String, bool, Vec<String>)> = sqlx::query_as(
        "SELECT u.id, u.email, u.name, COALESCE(b.last_used_at < now() - interval '1 minute', true), b.admin_scopes
         FROM bots b JOIN users u ON u.id = b.id
         WHERE b.key_hash = $1 AND (b.expires_at IS NULL OR b.expires_at > now())",
    )
    .bind(hash_token(key))
    .fetch_optional(db)
    .await?;
    let (id, email, name, stale, scopes) = row.ok_or(AppError::Unauthorized)?;
    if stale {
        // "Last used", written at most once a minute.
        sqlx::query("UPDATE bots SET last_used_at = now() WHERE id = $1").bind(id).execute(db).await?;
    }
    let scopes = parse_scopes(&scopes);
    let is_admin = scopes.contains(&BotScope::Admin);
    Ok(CurrentUser { id, email, name, is_admin, session_id: String::new(), is_bot: true, scopes })
}

pub async fn is_bot(db: &PgPool, user: Uuid) -> ApiResult<bool> {
    let r: Option<(bool,)> = sqlx::query_as("SELECT kind = 'bot' FROM users WHERE id = $1").bind(user).fetch_optional(db).await?;
    Ok(r.is_some_and(|r| r.0))
}

/// A bot's mailboxes are set on its page.
pub fn managed_elsewhere() -> AppError {
    AppError::BadRequest("A bot's mailboxes and roles are set on its page under Admin → Bots and API keys".into())
}

fn require_bot_admin(user: &CurrentUser) -> ApiResult<()> {
    if !user.is_admin {
        return Err(AppError::Forbidden("Only PoPosta admins manage bots and API keys".into()));
    }
    Ok(())
}

type RawBot = (
    Uuid, String, String, Option<String>, Vec<String>, DateTime<Utc>, Option<String>,
    Option<String>, Option<DateTime<Utc>>, Option<String>, Option<DateTime<Utc>>, Option<DateTime<Utc>>,
);

const BOT_SELECT: &str = "SELECT u.id, u.name, u.email, b.all_mailboxes_role, b.admin_scopes, b.created_at, c.name,
            b.key_prefix, b.key_created_at, k.name, b.expires_at, b.last_used_at
     FROM bots b JOIN users u ON u.id = b.id
     LEFT JOIN users c ON c.id = b.created_by LEFT JOIN users k ON k.id = b.key_created_by";

async fn info(db: &PgPool, r: RawBot) -> ApiResult<BotInfo> {
    let rows: Vec<(Uuid, String, String, String, String)> = sqlx::query_as(
        "SELECT i.id, i.slug, i.display_name, i.address, m.role FROM memberships m JOIN inboxes i ON i.id = m.inbox_id
         WHERE m.principal_id = $1 ORDER BY i.address",
    )
    .bind(r.0)
    .fetch_all(db)
    .await?;
    let now = Utc::now();
    Ok(BotInfo {
        id: r.0.to_string(),
        name: r.1,
        email: r.2,
        all_mailboxes: r.3.as_deref().and_then(Role::parse),
        mailboxes: rows
            .into_iter()
            .map(|(id, slug, name, address, role)| BotMailbox { inbox_id: id.to_string(), slug, name, address, role: Role::parse(&role).unwrap_or(Role::Viewer) })
            .collect(),
        scopes: parse_scopes(&r.4),
        created_at: r.5.timestamp_millis(),
        created_by: r.6,
        key: r.7.map(|prefix| BotKeyInfo {
            prefix,
            created_at: r.8.map(|t| t.timestamp_millis()).unwrap_or_default(),
            created_by: r.9,
            expires_at: r.10.map(|t| t.timestamp_millis()),
            expired: r.10.is_some_and(|t| t <= now),
            last_used: r.11.map(|t| t.timestamp_millis()),
        }),
    })
}

pub async fn load(db: &PgPool, id: Uuid) -> ApiResult<BotInfo> {
    let r: RawBot = sqlx::query_as(&format!("{BOT_SELECT} WHERE b.id = $1"))
        .bind(id)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| AppError::NotFound("Bot not found".into()))?;
    info(db, r).await
}

pub async fn all(db: &PgPool) -> ApiResult<Vec<BotInfo>> {
    let rows: Vec<RawBot> = sqlx::query_as(&format!("{BOT_SELECT} ORDER BY lower(u.name)")).fetch_all(db).await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        out.push(info(db, r).await?);
    }
    Ok(out)
}

/// The bot, if the user may manage bots.
async fn managed(s: &AppState, user: &CurrentUser, raw: &str) -> ApiResult<BotInfo> {
    require_bot_admin(user)?;
    let id = Uuid::parse_str(raw).map_err(|_| AppError::NotFound("Bot not found".into()))?;
    load(&s.db, id).await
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

fn bot_role(r: Role) -> ApiResult<Role> {
    if Role::BOT.contains(&r) {
        Ok(r)
    } else {
        Err(AppError::BadRequest("A bot can be Viewer, Drafter or User, not Manager".into()))
    }
}

/// Replaces the bot's mailbox roles and admin permissions. Returns a
/// one-line description for the audit log.
async fn save_access(s: &AppState, id: Uuid, all: Option<Role>, mailboxes: &[BotMailboxRole], scopes: &[BotScope]) -> ApiResult<String> {
    let all = all.map(bot_role).transpose()?;
    let mut chosen: Vec<(Uuid, String, Role)> = Vec::new();
    for m in mailboxes {
        let inbox = access::inbox(&s.db, &m.inbox_id).await?;
        let role = bot_role(m.role)?;
        chosen.retain(|c| c.0 != inbox.id);
        chosen.push((inbox.id, inbox.address, role));
    }
    let mut scopes: Vec<BotScope> = scopes.to_vec();
    scopes.sort();
    scopes.dedup();
    let mut tx = s.db.begin().await?;
    sqlx::query("UPDATE bots SET all_mailboxes_role = $2, admin_scopes = $3 WHERE id = $1")
        .bind(id)
        .bind(all.map(|r| r.as_str()))
        .bind(scopes.iter().map(|s| s.as_str().to_string()).collect::<Vec<_>>())
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM memberships WHERE principal_id = $1").bind(id).execute(&mut *tx).await?;
    for (inbox, _, role) in &chosen {
        sqlx::query("INSERT INTO memberships (principal_id, inbox_id, role) VALUES ($1, $2, $3)")
            .bind(id)
            .bind(inbox)
            .bind(role.as_str())
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    let mut parts: Vec<String> = Vec::new();
    if let Some(r) = all {
        parts.push(format!("{} in all mailboxes", r.as_str()));
    }
    parts.extend(chosen.iter().map(|(_, a, r)| format!("{} in {a}", r.as_str())));
    parts.extend(scopes.iter().map(|s| s.as_str().to_string()));
    Ok(if parts.is_empty() { "no access".into() } else { parts.join(", ") })
}

/// Stores a new key with its expiry (replacing any old key) and returns it
/// in clear, once.
async fn new_secret(db: &PgPool, id: Uuid, by: Option<Uuid>, expires: Option<DateTime<Utc>>) -> ApiResult<String> {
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
    .execute(db)
    .await?;
    Ok(key)
}

/// A new key with a ready-to-paste prompt for an AI assistant.
async fn issue(s: &AppState, id: Uuid, by: Uuid, expires: Option<DateTime<Utc>>) -> ApiResult<BotKeyIssued> {
    let key = new_secret(&s.db, id, Some(by), expires).await?;
    let bot = load(&s.db, id).await?;
    let until = match expires {
        Some(t) => format!("stops working on {}", t.format("%Y-%m-%d")),
        None => "doesn't expire".to_string(),
    };
    let prompt = bot_prompt(&s.cfg.public_url, Some(&bot), &key, &until);
    Ok(BotKeyIssued { bot, key, prompt })
}

async fn insert_bot(db: &PgPool, name: &str, by: Option<Uuid>) -> ApiResult<Uuid> {
    let id = Uuid::new_v4();
    let mut tx = db.begin().await?;
    sqlx::query("INSERT INTO users (id, oidc_issuer, oidc_subject, email, name, kind) VALUES ($1, 'poposta:bot', $2, $3, $4, 'bot')")
        .bind(id)
        .bind(id.to_string())
        .bind(format!("bot-{}@{BOT_DOMAIN}", id.simple()))
        .bind(name)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO bots (id, created_by) VALUES ($1, $2)").bind(id).bind(by).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(id)
}

/// A bot with full admin rights and its key, for the first start and the
/// `admin-key` command. Returns the key in clear.
pub async fn create_full_admin(db: &PgPool, name: &str, by: Option<Uuid>, expires: Option<DateTime<Utc>>) -> ApiResult<String> {
    let name = clean_name(name)?;
    let id = insert_bot(db, &name, by).await?;
    sqlx::query("UPDATE bots SET admin_scopes = '{admin}' WHERE id = $1").bind(id).execute(db).await?;
    let key = new_secret(db, id, by, expires).await?;
    audit(db, by, None, "bot.created", None, Some(&format!("{name}: admin")), "api").await?;
    Ok(key)
}

/// The PoPosta admin a bot works for: the person who made it, if they are
/// still an admin. Used for one-time browser sign-in links.
pub async fn admin_behind(db: &PgPool, user: &CurrentUser) -> ApiResult<Uuid> {
    if !user.is_bot {
        return Ok(user.id);
    }
    let r: Option<(Uuid,)> = sqlx::query_as(
        "SELECT u.id FROM bots b JOIN users u ON u.id = b.created_by WHERE b.id = $1 AND u.kind = 'person' AND u.is_admin",
    )
    .bind(user.id)
    .fetch_optional(db)
    .await?;
    r.map(|r| r.0).ok_or_else(|| AppError::Forbidden("The person who made this key is no longer a PoPosta admin, so it can't make sign-in links".into()))
}

/// Deletes a bot: its key, memberships and own drafts go with it.
pub async fn remove(s: &AppState, by: &CurrentUser, id: Uuid) -> ApiResult<String> {
    let bot = load(&s.db, id).await?;
    sqlx::query("DELETE FROM users WHERE id = $1 AND kind = 'bot'").bind(id).execute(&s.db).await?;
    audit(&s.db, Some(by.id), None, "bot.deleted", None, Some(&bot.name), "web").await?;
    Ok(format!("{} deleted", bot.name))
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

pub async fn list(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<Vec<BotInfo>>> {
    require_bot_admin(&user)?;
    Ok(Json(all(&s.db).await?))
}

/// Bots that can reach this mailbox, with their role there. For the
/// mailbox's Managers and PoPosta admins (only admins can change them).
pub async fn for_inbox(State(s): State<AppState>, user: CurrentUser, Path(inbox_ref): Path<String>) -> ApiResult<Json<Vec<MailboxBot>>> {
    let inbox = crate::admin::require_manager(&s, &user, &inbox_ref).await?;
    let id = inbox.id.to_string();
    let mut out = Vec::new();
    for b in all(&s.db).await? {
        let own = b.mailboxes.iter().find(|m| m.inbox_id == id).map(|m| m.role);
        let Some(role) = own.or(b.all_mailboxes) else { continue };
        out.push(MailboxBot {
            everywhere: own.is_none(),
            scopes: b.scopes.iter().copied().filter(|s| matches!(s, BotScope::Admin | BotScope::Mailboxes)).collect(),
            active: b.key.as_ref().is_some_and(|k| !k.expired),
            last_used: b.key.as_ref().and_then(|k| k.last_used),
            id: b.id,
            name: b.name,
            role,
        });
    }
    Ok(Json(out))
}

/// A new bot with its access and first key.
pub async fn create(State(s): State<AppState>, user: CurrentUser, Json(req): Json<BotCreate>) -> ApiResult<Json<BotKeyIssued>> {
    require_bot_admin(&user)?;
    let name = clean_name(&req.name)?;
    let expires = expiry(req.expires_at)?;
    let id = insert_bot(&s.db, &name, Some(user.id)).await?;
    let access = match save_access(&s, id, req.all_mailboxes, &req.mailboxes, &req.scopes).await {
        Ok(a) => a,
        Err(e) => {
            sqlx::query("DELETE FROM users WHERE id = $1").bind(id).execute(&s.db).await?;
            return Err(e);
        }
    };
    audit(&s.db, Some(user.id), None, "bot.created", None, Some(&format!("{name}: {access}")), "web").await?;
    Ok(Json(issue(&s, id, user.id, expires).await?))
}

pub async fn get(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<BotInfo>> {
    Ok(Json(managed(&s, &user, &id).await?))
}

/// Name and access, replaced as a whole.
pub async fn update(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>, Json(req): Json<BotUpdate>) -> ApiResult<Json<BotInfo>> {
    let bot = managed(&s, &user, &id).await?;
    let name = clean_name(&req.name)?;
    let bid: Uuid = bot.id.parse().unwrap_or_default();
    if bid == user.id && bot.scopes.contains(&BotScope::Admin) && !req.scopes.contains(&BotScope::Admin) {
        return Err(AppError::BadRequest("A bot can't take away its own admin rights".into()));
    }
    if name != bot.name {
        sqlx::query("UPDATE users SET name = $2 WHERE id = $1 AND kind = 'bot'").bind(bid).bind(&name).execute(&s.db).await?;
        audit(&s.db, Some(user.id), None, "bot.renamed", None, Some(&format!("{} → {name}", bot.name)), "web").await?;
    }
    let access = save_access(&s, bid, req.all_mailboxes, &req.mailboxes, &req.scopes).await?;
    let after = load(&s.db, bid).await?;
    if after.all_mailboxes != bot.all_mailboxes || after.mailboxes != bot.mailboxes || after.scopes != bot.scopes {
        audit(&s.db, Some(user.id), None, "bot.access_changed", None, Some(&format!("{name}: {access}")), "web").await?;
        s.hub.to_user(bid, ServerMsg::MembershipChanged).await;
    }
    Ok(Json(after))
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
    audit(&s.db, Some(user.id), None, "bot.key_generated", None, Some(&format!("{}, expires {until}", bot.name)), "web").await?;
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
    audit(&s.db, Some(user.id), None, "bot.key_revoked", None, Some(&bot.name), "web").await?;
    Ok(Json(load(&s.db, bid).await?))
}

//! Admin keys: "Authorization: Bearer ppa_…" acts as the PoPosta admin who
//! owns the key, through the JSON API and the MCP server (where it also
//! unlocks the admin tools). A key works only while its owner is a PoPosta
//! admin; it can expire and be revoked. Stored only as a sha256 hash.
//!
//! The first key is made on first start for POPOSTA_FIRST_ADMIN and printed
//! once in the server log, so a fresh container can be set up entirely over
//! MCP. `poposta-server admin-key` makes another one later.
//!
//! Login links: one-time browser sign-ins for the key's owner, so an admin who
//! works through MCP can open the web app without a sign-in provider.

use crate::auth::{hash_token, random_token, CurrentUser};
use crate::error::{ApiResult, AppError};
use crate::AppState;
use chrono::{DateTime, Duration, Utc};
use poposta_api_types::mcp_setup;
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

pub const KEY_PREFIX: &str = "ppa_";
const FIRST_KEY_SETTING: &str = "admin_key.first_issued";
const LINK_MINUTES: i64 = 15;

pub async fn authenticate(db: &PgPool, key: &str) -> ApiResult<CurrentUser> {
    let row: Option<(Uuid, Uuid, String, String, bool, bool)> = sqlx::query_as(
        "SELECT k.id, u.id, u.email, u.name, u.is_admin, COALESCE(k.last_used_at < now() - interval '1 minute', true)
         FROM admin_keys k JOIN users u ON u.id = k.user_id
         WHERE k.key_hash = $1 AND (k.expires_at IS NULL OR k.expires_at > now())",
    )
    .bind(hash_token(key))
    .fetch_optional(db)
    .await?;
    let (key_id, id, email, name, is_admin, stale) = row.ok_or(AppError::Unauthorized)?;
    if !is_admin {
        return Err(AppError::Unauthorized);
    }
    if stale {
        sqlx::query("UPDATE admin_keys SET last_used_at = now() WHERE id = $1").bind(key_id).execute(db).await?;
    }
    Ok(CurrentUser { id, email, name, is_admin: true, session_id: String::new(), is_bot: false, admin_key: true })
}

#[derive(Serialize)]
pub struct KeyInfo {
    pub id: String,
    pub name: String,
    pub prefix: String,
    pub owner: String,
    pub created_at: String,
    pub expires_at: Option<String>,
    pub last_used: Option<String>,
}

pub struct Issued {
    pub id: Uuid,
    pub key: String,
    pub expires_at: Option<DateTime<Utc>>,
}

/// Makes a key for `owner` (who must be a PoPosta admin) and returns it in clear, once.
pub async fn issue(db: &PgPool, owner: Uuid, name: &str, by: Option<Uuid>, expires_at: Option<DateTime<Utc>>) -> ApiResult<Issued> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(AppError::BadRequest("Give the key a name of up to 80 characters".into()));
    }
    let admin: Option<(bool,)> = sqlx::query_as("SELECT is_admin FROM users WHERE id = $1 AND kind = 'person'").bind(owner).fetch_optional(db).await?;
    if !admin.is_some_and(|a| a.0) {
        return Err(AppError::BadRequest("Admin keys belong to a PoPosta admin".into()));
    }
    let id = Uuid::new_v4();
    let key = format!("{KEY_PREFIX}{}", random_token());
    let prefix: String = key.chars().take(KEY_PREFIX.len() + 8).collect();
    sqlx::query("INSERT INTO admin_keys (id, user_id, name, key_hash, key_prefix, created_by, expires_at) VALUES ($1, $2, $3, $4, $5, $6, $7)")
        .bind(id)
        .bind(owner)
        .bind(name)
        .bind(hash_token(&key))
        .bind(&prefix)
        .bind(by)
        .bind(expires_at)
        .execute(db)
        .await?;
    crate::admin::audit(db, by.or(Some(owner)), None, "admin_key.created", None, Some(&format!("{name} ({prefix}…)")), "api").await?;
    Ok(Issued { id, key, expires_at })
}

pub async fn list(db: &PgPool) -> ApiResult<Vec<KeyInfo>> {
    let rows: Vec<(Uuid, String, String, String, DateTime<Utc>, Option<DateTime<Utc>>, Option<DateTime<Utc>>)> = sqlx::query_as(
        "SELECT k.id, k.name, k.key_prefix, u.email, k.created_at, k.expires_at, k.last_used_at
         FROM admin_keys k JOIN users u ON u.id = k.user_id ORDER BY k.created_at",
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name, prefix, owner, created, expires, used)| KeyInfo {
            id: id.to_string(),
            name,
            prefix: format!("{prefix}…"),
            owner,
            created_at: created.to_rfc3339(),
            expires_at: expires.map(|t| t.to_rfc3339()),
            last_used: used.map(|t| t.to_rfc3339()),
        })
        .collect())
}

pub async fn revoke(db: &PgPool, by: Uuid, id: &str) -> ApiResult<String> {
    let id = Uuid::parse_str(id.trim()).map_err(|_| AppError::NotFound("Admin key not found".into()))?;
    let gone: Option<(String, String)> = sqlx::query_as("DELETE FROM admin_keys WHERE id = $1 RETURNING name, key_prefix")
        .bind(id)
        .fetch_optional(db)
        .await?;
    let (name, prefix) = gone.ok_or_else(|| AppError::NotFound("Admin key not found".into()))?;
    crate::admin::audit(db, Some(by), None, "admin_key.revoked", None, Some(&format!("{name} ({prefix}…)")), "api").await?;
    Ok(format!("Admin key \"{name}\" revoked; it stopped working at once"))
}

/// The person with this email, made a PoPosta admin (created if they never signed in).
pub async fn ensure_admin_user(db: &PgPool, email: &str) -> ApiResult<Uuid> {
    let email = email.trim().to_lowercase();
    let existing: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM users WHERE lower(email) = $1 AND kind = 'person'").bind(&email).fetch_optional(db).await?;
    if let Some((id,)) = existing {
        sqlx::query("UPDATE users SET is_admin = true WHERE id = $1").bind(id).execute(db).await?;
        return Ok(id);
    }
    let id = Uuid::new_v4();
    let name = email.split('@').next().unwrap_or(&email).to_string();
    // Re-linked to the real provider by verified email at their first sign-in.
    sqlx::query("INSERT INTO users (id, oidc_issuer, oidc_subject, email, name, is_admin) VALUES ($1, $2, $3, $4, $5, true)")
        .bind(id)
        .bind(crate::auth::SETUP_ISSUER)
        .bind(&email)
        .bind(&email)
        .bind(&name)
        .execute(db)
        .await?;
    Ok(id)
}

/// The text printed with a new admin key: what it is and how to add it.
pub fn announce(base: &str, owner: &str, key: &str, expires_at: Option<DateTime<Utc>>) -> String {
    let line = "=".repeat(72);
    let setup = mcp_setup(base, "poposta-admin", key);
    let until = expires_at.map(|t| format!("It expires on {}.", t.format("%Y-%m-%d"))).unwrap_or_else(|| "It doesn't expire.".into());
    format!(
        "\n{line}\n PoPosta admin key for {owner} (shown only now; store it safely):\n\n   {key}\n\n {until} It acts as this PoPosta admin over MCP and the API: set up\n domains, mailboxes, people and bots from your AI assistant. Revoke it\n with the revoke_admin_key tool; `poposta-server admin-key` makes a new one.\n\n Add it to your assistant:\n\n{}\n{line}\n",
        indent(&setup.text())
    )
}

fn indent(t: &str) -> String {
    t.lines().map(|l| if l.is_empty() { String::new() } else { format!("   {l}") }).collect::<Vec<_>>().join("\n")
}

/// First start: one admin key for POPOSTA_FIRST_ADMIN, printed to the log.
/// Only ever once per installation, even if that key is revoked later.
pub async fn first_start(db: &PgPool, cfg: &crate::config::Config) -> ApiResult<()> {
    if cfg.first_admin_email.is_empty() {
        return Ok(());
    }
    let done: Option<(String,)> = sqlx::query_as("SELECT value FROM settings WHERE key = $1").bind(FIRST_KEY_SETTING).fetch_optional(db).await?;
    if done.is_some() {
        return Ok(());
    }
    let owner = ensure_admin_user(db, &cfg.first_admin_email).await?;
    let issued = issue(db, owner, "First admin key", None, None).await?;
    sqlx::query("INSERT INTO settings (key, value) VALUES ($1, $2) ON CONFLICT (key) DO NOTHING")
        .bind(FIRST_KEY_SETTING)
        .bind(issued.id.to_string())
        .execute(db)
        .await?;
    println!("{}", announce(&cfg.public_url, &cfg.first_admin_email, &issued.key, None));
    Ok(())
}

/// `poposta-server admin-key [--email <admin>] [--name <name>] [--expires-days <n>]`
pub async fn cli(db: &PgPool, cfg: &crate::config::Config, args: &[String]) -> anyhow::Result<()> {
    const USAGE: &str = "usage: poposta-server admin-key [--email <admin email>] [--name <name>] [--expires-days <n>]";
    let (mut email, mut name, mut days) = (cfg.first_admin_email.clone(), "Admin key".to_string(), None::<i64>);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = || it.next().cloned().ok_or_else(|| anyhow::anyhow!(USAGE));
        match a.as_str() {
            "--email" => email = val()?.to_lowercase(),
            "--name" => name = val()?,
            "--expires-days" => days = Some(val()?.parse().map_err(|_| anyhow::anyhow!(USAGE))?),
            _ => anyhow::bail!(USAGE),
        }
    }
    if email.is_empty() {
        anyhow::bail!("give --email (POPOSTA_FIRST_ADMIN is not set)");
    }
    let owner = ensure_admin_user(db, &email).await.map_err(|e| anyhow::anyhow!("{e}"))?;
    let expires = days.map(|d| Utc::now() + Duration::days(d));
    let issued = issue(db, owner, &name, None, expires).await.map_err(|e| anyhow::anyhow!("{e}"))?;
    println!("{}", announce(&cfg.public_url, &email, &issued.key, issued.expires_at));
    Ok(())
}

/// A one-time browser sign-in link for `user`, valid for 15 minutes.
pub async fn login_link(s: &AppState, user: Uuid, return_to: &str) -> ApiResult<String> {
    let return_to = if return_to.starts_with('/') && !return_to.starts_with("//") { return_to } else { "/" };
    let token = random_token();
    sqlx::query("DELETE FROM login_links WHERE expires_at < now()").execute(&s.db).await?;
    sqlx::query("INSERT INTO login_links (token_hash, user_id, return_to, expires_at) VALUES ($1, $2, $3, now() + make_interval(mins => $4))")
        .bind(hash_token(&token))
        .bind(user)
        .bind(return_to)
        .bind(LINK_MINUTES as i32)
        .execute(&s.db)
        .await?;
    Ok(format!("{}/auth/link/{token}", s.cfg.public_url.trim_end_matches('/')))
}

/// Uses up a login link: the user and where to go, if it is valid.
pub async fn take_link(db: &PgPool, token: &str) -> ApiResult<Option<(Uuid, String)>> {
    Ok(sqlx::query_as("DELETE FROM login_links WHERE token_hash = $1 AND expires_at > now() RETURNING user_id, return_to")
        .bind(hash_token(token))
        .fetch_optional(db)
        .await?)
}

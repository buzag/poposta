//! The first admin key and one-time browser sign-in links.
//!
//! Admin keys are bots with full admin rights (see `bots`): they act under
//! their own name through the API and the MCP server. The first one is made
//! on first start for POPOSTA_FIRST_ADMIN and printed once in the server log,
//! so a fresh container can be set up entirely over MCP.
//! `poposta-server admin-key` makes another one later.
//!
//! Login links: one-time browser sign-ins for a PoPosta admin, so an admin
//! who works through MCP can open the web app without a sign-in provider.

use crate::auth::{hash_token, random_token};
use crate::error::ApiResult;
use crate::AppState;
use chrono::{DateTime, Duration, Utc};
use poposta_api_types::mcp_setup;
use sqlx::PgPool;
use uuid::Uuid;

const FIRST_KEY_SETTING: &str = "admin_key.first_issued";
const LINK_MINUTES: i64 = 15;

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
/// `owner` is the PoPosta admin it was made for (its sign-in links are theirs).
pub fn announce(base: &str, owner: &str, key: &str, expires_at: Option<DateTime<Utc>>) -> String {
    let line = "=".repeat(72);
    let setup = mcp_setup(base, "poposta-admin", key);
    let until = expires_at.map(|t| format!("It expires on {}.", t.format("%Y-%m-%d"))).unwrap_or_else(|| "It doesn't expire.".into());
    format!(
        "\n{line}\n PoPosta admin key for {owner} (shown only now; store it safely):\n\n   {key}\n\n {until} It is a bot with full admin rights over MCP and the API: set up\n domains, mailboxes, people and bots from your AI assistant. Manage it in\n Admin → Bots and API keys; `poposta-server admin-key` makes a new one.\n\n Add it to your assistant:\n\n{}\n{line}\n",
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
    let key = crate::bots::create_full_admin(db, "First admin key", Some(owner), None).await?;
    sqlx::query("INSERT INTO settings (key, value) VALUES ($1, $2) ON CONFLICT (key) DO NOTHING")
        .bind(FIRST_KEY_SETTING)
        .bind(Utc::now().to_rfc3339())
        .execute(db)
        .await?;
    println!("{}", announce(&cfg.public_url, &cfg.first_admin_email, &key, None));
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
    let key = crate::bots::create_full_admin(db, &name, Some(owner), expires).await.map_err(|e| anyhow::anyhow!("{e}"))?;
    println!("{}", announce(&cfg.public_url, &email, &key, expires));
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

//! The first admin key and one-time browser sign-in links.
//!
//! Admin keys are bots with full admin rights (see `bots`): they act under
//! their own name through the API and the MCP server. The first one is made
//! on first start and written to a file for the admin (or printed once in the
//! server log, without a state directory), so a fresh container
//! can be set up entirely over MCP. It belongs to the setup admin until the
//! first person signs in (see `firstadmin`).
//! `poposta-server admin-key` makes another one later.
//!
//! Login links: one-time browser sign-ins for a PoPosta admin, so an admin
//! who works through MCP can open the web app without a sign-in provider.
//! `poposta-server sign-in-link` makes one on the server, for when every
//! admin has lost access.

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
    let handover = if owner == SETUP_OWNER { " The first person who signs in with your\n sign-in provider becomes the admin and takes it over.\n" } else { "" };
    format!(
        "\n{line}\n PoPosta admin key for {owner} (shown only now; store it safely):\n\n   {key}\n\n {until}{handover} It is a bot with full admin rights over MCP and the API: set up\n domains, mailboxes, people and bots from your AI assistant. Manage it in\n Admin → Bots and API keys; `poposta-server admin-key` makes a new one.\n\n Add it to your assistant:\n\n{}\n{line}\n",
        indent(&setup.text())
    )
}

/// The first admin key went to a file: where it is and how to use it, without the key.
fn announce_file(base: &str, path: &std::path::Path) -> String {
    let line = "=".repeat(72);
    let read = crate::ops::where_is(crate::ops::FIRST_KEY_FILE, &format!("cat {}", path.display()));
    let setup = mcp_setup(base, "poposta-admin", "$POPOSTA_ADMIN_KEY");
    format!(
        "\n{line}\n PoPosta made an admin key for the setup admin. It is not in this log:\n it is in {path}, readable only by root. Read it with:\n\n   {read}\n\n It is a bot with full admin rights over MCP and the API: set up\n domains, mailboxes, people and bots from your AI assistant. The first\n person who signs in with your sign-in provider becomes the admin and\n takes it over. Store the key safely, then delete the file. Manage it in\n Admin → Bots and API keys; `poposta-server admin-key` makes a new one.\n\n Add it to your assistant, with the key in POPOSTA_ADMIN_KEY:\n\n   POPOSTA_ADMIN_KEY=$({read})\n\n{}\n{line}\n",
        indent(&setup.text()),
        path = path.display(),
    )
}

fn indent(t: &str) -> String {
    t.lines().map(|l| if l.is_empty() { String::new() } else { format!("   {l}") }).collect::<Vec<_>>().join("\n")
}

const SETUP_OWNER: &str = "the setup admin";

/// First start of a fresh install: one admin key for the setup admin,
/// printed to the log. Only ever once per installation, even if that key is
/// revoked later; never for an install that already has an admin.
pub async fn first_start(db: &PgPool, cfg: &crate::config::Config) -> ApiResult<()> {
    let done: Option<(String,)> = sqlx::query_as("SELECT value FROM settings WHERE key = $1").bind(FIRST_KEY_SETTING).fetch_optional(db).await?;
    if done.is_some() {
        return Ok(());
    }
    let fresh = !crate::firstadmin::any_admin(db).await?;
    sqlx::query("INSERT INTO settings (key, value) VALUES ($1, $2) ON CONFLICT (key) DO NOTHING")
        .bind(FIRST_KEY_SETTING)
        .bind(Utc::now().to_rfc3339())
        .execute(db)
        .await?;
    if fresh {
        let owner = crate::firstadmin::setup_user(db).await?;
        let key = crate::bots::create_full_admin(db, "First admin key", Some(owner), None).await?;
        // Into a file the admin reads, not the log (logs get collected and shared).
        match crate::ops::write_secret(crate::ops::FIRST_KEY_FILE, &format!("{key}\n")) {
            Some(path) => println!("{}", announce_file(&cfg.public_url, &path)),
            // Never into the log: the admin makes a new key from the shell.
            None => println!(
                "PoPosta made a first admin key, but could not write it to POPOSTA_STATE_DIR. Make a new one with: poposta-server admin-key"
            ),
        }
    }
    Ok(())
}

/// The admin a CLI command acts for: the person with `--email` (made an admin),
/// or the setup admin while no other admin exists.
async fn cli_owner(db: &PgPool, email: &str, allow_setup: bool) -> anyhow::Result<(Uuid, String)> {
    let err = |e: crate::error::AppError| anyhow::anyhow!("{e}");
    if !email.is_empty() {
        return Ok((ensure_admin_user(db, email).await.map_err(err)?, email.to_string()));
    }
    if !allow_setup && crate::firstadmin::any_admin(db).await.map_err(err)? {
        anyhow::bail!("give --email <admin email>: the key belongs to that PoPosta admin");
    }
    Ok((crate::firstadmin::setup_user(db).await.map_err(err)?, SETUP_OWNER.to_string()))
}

/// `poposta-server admin-key [--email <admin>] [--name <name>] [--expires-days <n>]`
pub async fn cli(db: &PgPool, cfg: &crate::config::Config, args: &[String]) -> anyhow::Result<()> {
    const USAGE: &str = "usage: poposta-server admin-key [--email <admin email>] [--name <name>] [--expires-days <n>]";
    let (mut email, mut name, mut days) = (String::new(), "Admin key".to_string(), None::<i64>);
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
    let (owner, label) = cli_owner(db, &email, false).await?;
    let expires = days.map(|d| Utc::now() + Duration::days(d));
    let key = crate::bots::create_full_admin(db, &name, Some(owner), expires).await.map_err(|e| anyhow::anyhow!("{e}"))?;
    println!("{}", announce(&cfg.public_url, &label, &key, expires));
    Ok(())
}

/// `poposta-server sign-in-link [--email <email>]`: the way back in when every
/// admin has lost access. A one-time browser link, valid 15 minutes, that
/// signs in the setup admin (or, with --email, that person, made an admin),
/// with or without a working sign-in provider.
pub async fn sign_in_link_cli(db: &PgPool, cfg: &crate::config::Config, args: &[String]) -> anyhow::Result<()> {
    const USAGE: &str = "usage: poposta-server sign-in-link [--email <email>]";
    let email = match args {
        [] => String::new(),
        [flag, e] if flag == "--email" => e.trim().to_lowercase(),
        _ => anyhow::bail!(USAGE),
    };
    if !email.is_empty() && !email.contains('@') {
        anyhow::bail!(USAGE);
    }
    let (owner, label) = cli_owner(db, &email, true).await?;
    let url = make_link(db, &cfg.public_url, owner, "/admin/system").await.map_err(|e| anyhow::anyhow!("{e}"))?;
    crate::admin::audit(db, Some(owner), None, "auth.recovery_link", None, Some(&label), "cli").await.map_err(|e| anyhow::anyhow!("{e}"))?;
    let line = "=".repeat(72);
    let who = if email.is_empty() { "the setup admin".to_string() } else { format!("{email} (now a PoPosta admin)") };
    println!(
        "\n{line}\n One-time sign-in link for {who}.\n It works once, within {LINK_MINUTES} minutes:\n\n   {url}\n\n Then fix the sign-in provider in Admin → System settings, or give\n someone PoPosta admin rights in Admin → People.\n{line}\n"
    );
    Ok(())
}

/// A one-time browser sign-in link for `user`, valid for 15 minutes.
pub async fn login_link(s: &AppState, user: Uuid, return_to: &str) -> ApiResult<String> {
    make_link(&s.db, &s.cfg.public_url, user, return_to).await
}

async fn make_link(db: &PgPool, base: &str, user: Uuid, return_to: &str) -> ApiResult<String> {
    let return_to = crate::auth::local_path(return_to).unwrap_or_else(|| "/".into());
    let token = random_token();
    sqlx::query("DELETE FROM login_links WHERE expires_at < now()").execute(db).await?;
    sqlx::query("INSERT INTO login_links (token_hash, user_id, return_to, expires_at) VALUES ($1, $2, $3, now() + make_interval(mins => $4))")
        .bind(hash_token(&token))
        .bind(user)
        .bind(&return_to)
        .bind(LINK_MINUTES as i32)
        .execute(db)
        .await?;
    Ok(format!("{}/auth/link/{token}", base.trim_end_matches('/')))
}

/// Uses up a login link: the user and where to go, if it is valid.
pub async fn take_link(db: &PgPool, token: &str) -> ApiResult<Option<(Uuid, String)>> {
    Ok(sqlx::query_as("DELETE FROM login_links WHERE token_hash = $1 AND expires_at > now() RETURNING user_id, return_to")
        .bind(hash_token(token))
        .fetch_optional(db)
        .await?)
}

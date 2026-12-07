//! The first admin.
//!
//! A fresh install has no admin. Until someone signs in with the sign-in
//! provider, the setup link (a file for the admin, or the server log) and the first-start admin key
//! act as the *setup admin*, a placeholder user. The first person who signs in
//! with the provider while no other admin exists becomes the admin and takes
//! over from the setup admin: its browser session, its admin keys and its
//! history become theirs.
//!
//! `poposta-server sign-in-link` brings the setup admin back for 15 minutes
//! when every admin has lost access.

use crate::error::ApiResult;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

/// The setup admin: `users` row with this issuer and subject. Its email has
/// no "@", so it never matches a verified email or an invite.
pub const SETUP_SUBJECT: &str = "setup";
const SETUP_EMAIL: &str = "setup";
const SETUP_NAME: &str = "Setup admin";

/// SQL condition: an admin person other than the setup admin.
pub const REAL_ADMIN: &str = "kind = 'person' AND is_admin AND NOT (oidc_issuer = 'poposta:setup' AND oidc_subject = 'setup')";

/// Serializes first sign-ins, so two people can't both become the first admin.
pub async fn lock(tx: &mut PgConnection) -> ApiResult<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(7366854451225110)").execute(tx).await?;
    Ok(())
}

/// Is there an admin other than the setup admin (signed in or named by email)?
pub async fn admin_exists(db: &mut PgConnection) -> ApiResult<bool> {
    let (n,): (bool,) = sqlx::query_as(&format!("SELECT EXISTS (SELECT 1 FROM users WHERE {REAL_ADMIN})")).fetch_one(db).await?;
    Ok(n)
}

pub async fn any_admin(db: &PgPool) -> ApiResult<bool> {
    admin_exists(&mut *db.acquire().await?).await
}

pub async fn setup_id(db: &mut PgConnection) -> ApiResult<Option<Uuid>> {
    let r: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM users WHERE oidc_issuer = $1 AND oidc_subject = $2")
        .bind(crate::auth::SETUP_ISSUER)
        .bind(SETUP_SUBJECT)
        .fetch_optional(db)
        .await?;
    Ok(r.map(|r| r.0))
}

/// The setup admin, created if needed and made an admin (again).
pub async fn setup_user(db: &PgPool) -> ApiResult<Uuid> {
    let id: (Uuid,) = sqlx::query_as(
        "INSERT INTO users (id, oidc_issuer, oidc_subject, email, name, is_admin) VALUES ($1, $2, $3, $4, $5, true)
         ON CONFLICT (oidc_issuer, oidc_subject) DO UPDATE SET is_admin = true
         RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(crate::auth::SETUP_ISSUER)
    .bind(SETUP_SUBJECT)
    .bind(SETUP_EMAIL)
    .bind(SETUP_NAME)
    .fetch_one(db)
    .await?;
    Ok(id.0)
}

/// `person` became the first admin while the setup admin is a separate row:
/// its admin keys become theirs, and the setup admin is retired.
pub async fn hand_over(tx: &mut PgConnection, setup: Option<Uuid>, person: Uuid) -> ApiResult<()> {
    let Some(setup) = setup.filter(|s| *s != person) else { return Ok(()) };
    sqlx::query("UPDATE bots SET created_by = $2 WHERE created_by = $1").bind(setup).bind(person).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM sessions WHERE user_id = $1").bind(setup).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM login_links WHERE user_id = $1").bind(setup).execute(&mut *tx).await?;
    sqlx::query("UPDATE users SET is_admin = false WHERE id = $1").bind(setup).execute(&mut *tx).await?;
    Ok(())
}

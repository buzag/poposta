//! Login through any standard OIDC provider (Dex in dev, Zitadel in prod).
//! The backend is the only OIDC client; apps get our own session cookie.
//! Users are keyed by issuer + subject and re-linked by verified email.

use crate::error::{ApiResult, AppError};
use crate::AppState;
use axum::extract::{FromRequestParts, Query, State};
use axum::http::request::Parts;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use openidconnect::core::{CoreAuthenticationFlow, CoreClient, CoreProviderMetadata};
use openidconnect::{
    AuthorizationCode, ClientId, ClientSecret, CsrfToken, EndpointMaybeSet, EndpointNotSet, EndpointSet, IssuerUrl, Nonce,
    OAuth2TokenResponse, PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, RefreshToken, Scope, TokenResponse,
};
use rand::RngCore;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::time::Duration;
use uuid::Uuid;

pub const SESSION_COOKIE: &str = "poposta_session";
const SESSION_DAYS: i64 = 30;

type OidcClient = CoreClient<EndpointSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointMaybeSet, EndpointMaybeSet>;

pub struct Oidc {
    client: OidcClient,
    http: reqwest::Client,
    issuer: String,
}

impl Oidc {
    pub async fn discover(cfg: &crate::config::Config) -> anyhow::Result<Self> {
        let http = reqwest::ClientBuilder::new()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .build()?;
        let mut attempt = 0;
        let meta = loop {
            match CoreProviderMetadata::discover_async(IssuerUrl::new(cfg.oidc_issuer.clone())?, &http).await {
                Ok(m) => break m,
                Err(e) if attempt < 30 => {
                    attempt += 1;
                    tracing::warn!(error = %e, "OIDC discovery failed, retrying");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
                Err(e) => return Err(e.into()),
            }
        };
        let client = CoreClient::from_provider_metadata(
            meta,
            ClientId::new(cfg.oidc_client_id.clone()),
            Some(ClientSecret::new(cfg.oidc_client_secret.clone())),
        )
        .set_redirect_uri(RedirectUrl::new(format!("{}/auth/callback", cfg.public_url))?);
        Ok(Oidc { client, http, issuer: cfg.oidc_issuer.clone() })
    }
}

fn random_token() -> String {
    let mut b = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut b);
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

pub fn hash_token(t: &str) -> String {
    let d = Sha256::digest(t.as_bytes());
    d.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Deserialize)]
pub struct LoginQuery {
    return_to: Option<String>,
}

pub async fn login(State(s): State<AppState>, Query(q): Query<LoginQuery>) -> ApiResult<Response> {
    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
    let (url, csrf, nonce) = s
        .oidc
        .client
        .authorize_url(CoreAuthenticationFlow::AuthorizationCode, CsrfToken::new_random, Nonce::new_random)
        .add_scope(Scope::new("email".into()))
        .add_scope(Scope::new("profile".into()))
        .add_scope(Scope::new("offline_access".into()))
        .set_pkce_challenge(challenge)
        .url();
    sqlx::query("DELETE FROM login_states WHERE created_at < now() - interval '15 minutes'")
        .execute(&s.db)
        .await?;
    sqlx::query("INSERT INTO login_states (state, pkce_verifier, nonce, return_to) VALUES ($1, $2, $3, $4)")
        .bind(csrf.secret())
        .bind(verifier.secret())
        .bind(nonce.secret())
        .bind(q.return_to.filter(|r| r.starts_with('/') && !r.starts_with("//")))
        .execute(&s.db)
        .await?;
    Ok(Redirect::to(url.as_str()).into_response())
}

#[derive(Deserialize)]
pub struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

pub async fn callback(State(s): State<AppState>, jar: CookieJar, Query(q): Query<CallbackQuery>) -> ApiResult<Response> {
    if let Some(e) = q.error {
        return Err(AppError::BadRequest(format!("Sign-in failed: {e}")));
    }
    let (Some(code), Some(state)) = (q.code, q.state) else {
        return Err(AppError::BadRequest("Missing code".into()));
    };
    let row: Option<(String, String, Option<String>)> =
        sqlx::query_as("DELETE FROM login_states WHERE state = $1 RETURNING pkce_verifier, nonce, return_to")
            .bind(&state)
            .fetch_optional(&s.db)
            .await?;
    let Some((verifier, nonce, return_to)) = row else {
        return Err(AppError::BadRequest("Sign-in expired, please try again".into()));
    };
    let token = s
        .oidc
        .client
        .exchange_code(AuthorizationCode::new(code))
        .map_err(|e| anyhow::anyhow!("token endpoint: {e}"))?
        .set_pkce_verifier(PkceCodeVerifier::new(verifier))
        .request_async(&s.oidc.http)
        .await
        .map_err(|e| anyhow::anyhow!("code exchange: {e}"))?;
    let id_token = token.id_token().ok_or_else(|| anyhow::anyhow!("no id_token"))?;
    let claims = id_token
        .claims(&s.oidc.client.id_token_verifier(), &Nonce::new(nonce))
        .map_err(|e| anyhow::anyhow!("id token: {e}"))?;
    let subject = claims.subject().as_str().to_string();
    let email = claims
        .email()
        .map(|e| e.as_str().to_lowercase())
        .ok_or_else(|| AppError::BadRequest("The identity provider did not return an email".into()))?;
    let verified = claims.email_verified().unwrap_or(false);
    let name = claims
        .name()
        .and_then(|n| n.get(None))
        .map(|n| n.as_str().to_string())
        .unwrap_or_else(|| email.split('@').next().unwrap_or(&email).to_string());
    let refresh = token.refresh_token().map(|r| r.secret().clone());

    let user_id = upsert_user(&s, &subject, &email, verified, &name).await?;
    let raw = random_token();
    sqlx::query(
        "INSERT INTO sessions (id, user_id, client, idp_refresh_token, expires_at) VALUES ($1, $2, 'web', $3, now() + make_interval(days => $4))",
    )
    .bind(hash_token(&raw))
    .bind(user_id)
    .bind(refresh)
    .bind(SESSION_DAYS as i32)
    .execute(&s.db)
    .await?;
    // Providers like Dex keep one refresh token per user and client: a new
    // login invalidates the previous one. All of the user's sessions share the
    // newest token, so signing in elsewhere never signs this browser out.
    sqlx::query("UPDATE sessions SET idp_refresh_token = (SELECT idp_refresh_token FROM sessions WHERE id = $2) WHERE user_id = $1 AND id <> $2")
        .bind(user_id)
        .bind(hash_token(&raw))
        .execute(&s.db)
        .await?;
    let cookie = Cookie::build((SESSION_COOKIE, raw))
        .path("/")
        .http_only(true)
        .same_site(SameSite::Lax)
        .secure(s.cfg.secure_cookies)
        .max_age(time_days(SESSION_DAYS))
        .build();
    Ok((jar.add(cookie), Redirect::to(return_to.as_deref().unwrap_or("/"))).into_response())
}

fn time_days(d: i64) -> time::Duration {
    time::Duration::days(d)
}

async fn upsert_user(s: &AppState, subject: &str, email: &str, verified: bool, name: &str) -> ApiResult<Uuid> {
    let issuer = &s.oidc.issuer;
    let make_admin = !s.cfg.first_admin_email.is_empty() && s.cfg.first_admin_email == email;
    let existing: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM users WHERE oidc_issuer = $1 AND oidc_subject = $2")
        .bind(issuer)
        .bind(subject)
        .fetch_optional(&s.db)
        .await?;
    let id = if let Some((id,)) = existing {
        sqlx::query("UPDATE users SET email = $2, name = $3, last_login = now(), is_admin = is_admin OR $4 WHERE id = $1")
            .bind(id)
            .bind(email)
            .bind(name)
            .bind(make_admin)
            .execute(&s.db)
            .await?;
        id
    } else {
        // After a provider change, re-link by verified email.
        let by_email: Option<(Uuid,)> = if verified {
            sqlx::query_as("SELECT id FROM users WHERE lower(email) = $1").bind(email).fetch_optional(&s.db).await?
        } else {
            None
        };
        if let Some((id,)) = by_email {
            sqlx::query(
                "UPDATE users SET oidc_issuer = $2, oidc_subject = $3, name = $4, last_login = now(), is_admin = is_admin OR $5 WHERE id = $1",
            )
            .bind(id)
            .bind(issuer)
            .bind(subject)
            .bind(name)
            .bind(make_admin)
            .execute(&s.db)
            .await?;
            id
        } else {
            let id = Uuid::new_v4();
            sqlx::query("INSERT INTO users (id, oidc_issuer, oidc_subject, email, name, is_admin, last_login) VALUES ($1,$2,$3,$4,$5,$6,now())")
                .bind(id)
                .bind(issuer)
                .bind(subject)
                .bind(email)
                .bind(name)
                .bind(make_admin)
                .execute(&s.db)
                .await?;
            id
        }
    };
    if verified {
        // Invites become memberships on the first login with that verified email.
        let accepted = sqlx::query(
            "INSERT INTO memberships (principal_id, inbox_id, role)
             SELECT $1, inbox_id, role FROM invites WHERE lower(email) = $2 AND expires_at > now()
             ON CONFLICT (principal_id, inbox_id) DO UPDATE SET role = EXCLUDED.role",
        )
        .bind(id)
        .bind(email)
        .execute(&s.db)
        .await?
        .rows_affected();
        if accepted > 0 {
            sqlx::query("DELETE FROM invites WHERE lower(email) = $1").bind(email).execute(&s.db).await?;
            crate::admin::audit(&s.db, Some(id), None, "invite.accepted", None, Some(email), "web").await?;
        }
    }
    Ok(id)
}

pub async fn logout(State(s): State<AppState>, jar: CookieJar) -> ApiResult<Response> {
    if let Some(c) = jar.get(SESSION_COOKIE) {
        sqlx::query("DELETE FROM sessions WHERE id = $1").bind(hash_token(c.value())).execute(&s.db).await?;
    }
    let jar = jar.remove(Cookie::build(SESSION_COOKIE).path("/").build());
    Ok((jar, Redirect::to("/login")).into_response())
}

/// The signed-in user, resolved from the session cookie.
#[derive(Clone, Debug)]
pub struct CurrentUser {
    pub id: Uuid,
    pub email: String,
    pub name: String,
    pub is_admin: bool,
}

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, s: &AppState) -> Result<Self, Self::Rejection> {
        let jar = CookieJar::from_headers(&parts.headers);
        let token = jar.get(SESSION_COOKIE).map(|c| c.value().to_string()).ok_or(AppError::Unauthorized)?;
        let row: Option<(Uuid, String, String, bool)> = sqlx::query_as(
            "SELECT u.id, u.email, u.name, u.is_admin FROM sessions s JOIN users u ON u.id = s.user_id
             WHERE s.id = $1 AND s.expires_at > now()",
        )
        .bind(hash_token(&token))
        .fetch_optional(&s.db)
        .await?;
        let (id, email, name, is_admin) = row.ok_or(AppError::Unauthorized)?;
        Ok(CurrentUser { id, email, name, is_admin })
    }
}

impl axum::extract::OptionalFromRequestParts<AppState> for CurrentUser {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, s: &AppState) -> Result<Option<Self>, Self::Rejection> {
        match <CurrentUser as FromRequestParts<AppState>>::from_request_parts(parts, s).await {
            Ok(u) => Ok(Some(u)),
            Err(AppError::Unauthorized) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// Offboarding: every 15 minutes each session's provider refresh token is used.
/// If the provider rejects it (user disabled), all the user's sessions end.
pub fn spawn_idp_refresh(s: AppState) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            if let Err(e) = refresh_due(&s).await {
                tracing::warn!(error = %e, "idp refresh pass failed");
            }
        }
    });
}

async fn refresh_due(s: &AppState) -> anyhow::Result<()> {
    sqlx::query("DELETE FROM sessions WHERE expires_at < now()").execute(&s.db).await?;
    // One check per user (not per session), using the user's newest token.
    let due: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT DISTINCT ON (user_id) user_id, idp_refresh_token FROM sessions
         WHERE idp_refresh_token IS NOT NULL
           AND user_id IN (SELECT user_id FROM sessions WHERE idp_checked_at < now() - interval '15 minutes')
         ORDER BY user_id, created_at DESC LIMIT 50",
    )
    .fetch_all(&s.db)
    .await?;
    for (user_id, token) in due {
        let rt = RefreshToken::new(token.clone());
        let req = match s.oidc.client.exchange_refresh_token(&rt) {
            Ok(r) => r,
            Err(_) => continue,
        };
        match req.request_async(&s.oidc.http).await {
            Ok(tok) => {
                let next = tok.refresh_token().map(|r| r.secret().clone());
                sqlx::query(
                    "UPDATE sessions SET idp_checked_at = now(), idp_refresh_token = COALESCE($2, idp_refresh_token) WHERE user_id = $1",
                )
                .bind(user_id)
                .bind(next)
                .execute(&s.db)
                .await?;
            }
            Err(openidconnect::RequestTokenError::ServerResponse(e)) => {
                // A login that happened meanwhile brought a newer token: not a revocation.
                let (newest,): (Option<String>,) = sqlx::query_as(
                    "SELECT idp_refresh_token FROM sessions WHERE user_id = $1 ORDER BY created_at DESC LIMIT 1",
                )
                .bind(user_id)
                .fetch_optional(&s.db)
                .await?
                .unwrap_or((None,));
                if newest.as_deref() != Some(token.as_str()) {
                    continue;
                }
                tracing::info!(user = %user_id, error = ?e.error(), "provider refused refresh; ending sessions");
                sqlx::query("DELETE FROM sessions WHERE user_id = $1").bind(user_id).execute(&s.db).await?;
                crate::admin::audit(&s.db, Some(user_id), None, "sessions.revoked_by_idp", None, None, "web").await?;
            }
            Err(e) => tracing::warn!(error = %e, "refresh request failed; will retry"),
        }
    }
    Ok(())
}

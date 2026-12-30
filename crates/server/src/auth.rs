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
/// A session not used for this long ends, even before it expires.
const IDLE_DAYS: i64 = 14;
const SESSION_DAYS: i64 = 30;

type OidcClient = CoreClient<EndpointSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointMaybeSet, EndpointMaybeSet>;

/// Provider settings: from the admin UI (database) or from poposta.env.
#[derive(Clone, Debug, PartialEq)]
pub struct OidcSettings {
    pub issuer: String,
    pub client_id: String,
    pub client_secret: String,
}

pub struct Oidc {
    client: OidcClient,
    http: reqwest::Client,
    pub settings: OidcSettings,
}

impl Oidc {
    /// Loads the provider's discovery document; `retries` × 2 s on failure.
    pub async fn discover(settings: OidcSettings, public_url: &str, retries: u32) -> anyhow::Result<Self> {
        let http = crate::extraca::client()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .build()?;
        let issuer = IssuerUrl::new(settings.issuer.clone()).map_err(|e| anyhow::anyhow!("issuer URL: {e}"))?;
        let mut attempt = 0;
        let meta = loop {
            match CoreProviderMetadata::discover_async(issuer.clone(), &http).await {
                Ok(m) => break m,
                Err(e) if attempt < retries => {
                    attempt += 1;
                    tracing::warn!(error = %crate::ops::error_chain(&e), "OIDC discovery failed, retrying");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
                Err(e) => return Err(anyhow::anyhow!("could not load {}/.well-known/openid-configuration: {}", settings.issuer.trim_end_matches('/'), crate::ops::error_chain(&e))),
            }
        };
        let client = CoreClient::from_provider_metadata(
            meta,
            ClientId::new(settings.client_id.clone()),
            Some(ClientSecret::new(settings.client_secret.clone())),
        )
        .set_redirect_uri(RedirectUrl::new(format!("{public_url}/auth/callback"))?);
        Ok(Oidc { client, http, settings })
    }

    fn authorize(&self) -> (url::Url, CsrfToken, Nonce, PkceCodeVerifier) {
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let (url, csrf, nonce) = self
            .client
            .authorize_url(CoreAuthenticationFlow::AuthorizationCode, CsrfToken::new_random, Nonce::new_random)
            .add_scope(Scope::new("email".into()))
            .add_scope(Scope::new("profile".into()))
            .add_scope(Scope::new("offline_access".into()))
            .set_pkce_challenge(challenge)
            .url();
        (url, csrf, nonce, verifier)
    }

    /// Exchanges an authorization code and checks the ID token.
    async fn identify(&self, code: String, verifier: String, nonce: String) -> anyhow::Result<Identity> {
        let token = self
            .client
            .exchange_code(AuthorizationCode::new(code))
            .map_err(|e| anyhow::anyhow!("token endpoint: {e}"))?
            .set_pkce_verifier(PkceCodeVerifier::new(verifier))
            .request_async(&self.http)
            .await
            .map_err(|e| anyhow::anyhow!("code exchange failed (check the client ID and secret): {e}"))?;
        let id_token = token.id_token().ok_or_else(|| anyhow::anyhow!("the provider returned no ID token"))?;
        // Zitadel always adds its project ID to `aud` next to our client ID.
        // Accept extra audiences, but then require `azp` to name us, so a
        // token issued to another client can't be replayed here.
        let verifier = self.client.id_token_verifier().set_other_audience_verifier_fn(|_| true);
        let claims = id_token.claims(&verifier, &Nonce::new(nonce)).map_err(|e| anyhow::anyhow!("ID token: {e}"))?;
        if claims.audiences().len() > 1 {
            let ours = self.client.client_id().as_str();
            match claims.authorized_party() {
                Some(azp) if azp.as_str() == ours => {}
                other => anyhow::bail!(
                    "ID token: issued to `{}`, not this client `{ours}`",
                    other.map(|a| a.as_str()).unwrap_or("(no azp claim)")
                ),
            }
        }
        let email = claims
            .email()
            .map(|e| e.as_str().to_lowercase())
            .ok_or_else(|| anyhow::anyhow!("the identity provider did not return an email"))?;
        Ok(Identity {
            subject: claims.subject().as_str().to_string(),
            verified: claims.email_verified().unwrap_or(false),
            name: claims
                .name()
                .and_then(|n| n.get(None))
                .map(|n| n.as_str().to_string())
                .unwrap_or_else(|| email.split('@').next().unwrap_or(&email).to_string()),
            email,
            refresh: token.refresh_token().map(|r| r.secret().clone()),
        })
    }
}

struct Identity {
    subject: String,
    email: String,
    verified: bool,
    name: String,
    refresh: Option<String>,
}

/// The live provider client; swapped without a restart when an admin
/// activates new settings. Empty in setup mode (no provider configured yet).
pub struct OidcHolder {
    current: std::sync::RwLock<Option<std::sync::Arc<Oidc>>>,
    source: std::sync::RwLock<&'static str>,
}

impl OidcHolder {
    pub fn new(oidc: Option<Oidc>, source: &'static str) -> Self {
        OidcHolder { current: std::sync::RwLock::new(oidc.map(std::sync::Arc::new)), source: std::sync::RwLock::new(source) }
    }
    /// The live provider; `None` in setup mode.
    pub fn get(&self) -> Option<std::sync::Arc<Oidc>> {
        self.current.read().expect("oidc lock").clone()
    }
    /// The live provider's settings; empty in setup mode.
    pub fn settings(&self) -> OidcSettings {
        self.get()
            .map(|o| o.settings.clone())
            .unwrap_or(OidcSettings { issuer: String::new(), client_id: String::new(), client_secret: String::new() })
    }
    /// "database" (admin UI), "environment" (poposta.env) or "setup" (none yet).
    pub fn source(&self) -> &'static str {
        *self.source.read().expect("oidc lock")
    }
    pub fn is_setup_mode(&self) -> bool {
        self.current.read().expect("oidc lock").is_none()
    }
    fn set(&self, oidc: Oidc, source: &'static str) {
        *self.current.write().expect("oidc lock") = Some(std::sync::Arc::new(oidc));
        *self.source.write().expect("oidc lock") = source;
    }
}

const PENDING: &str = "pending.";

pub async fn load_settings(db: &sqlx::PgPool, prefix: &str) -> ApiResult<Option<OidcSettings>> {
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT key, value FROM settings WHERE key = ANY($1)")
        .bind(vec![format!("{prefix}oidc_issuer"), format!("{prefix}oidc_client_id"), format!("{prefix}oidc_client_secret")])
        .fetch_all(db)
        .await?;
    let get = |k: &str| rows.iter().find(|(key, _)| *key == format!("{prefix}{k}")).map(|(_, v)| v.clone());
    Ok(match (get("oidc_issuer"), get("oidc_client_id"), get("oidc_client_secret")) {
        (Some(issuer), Some(client_id), Some(client_secret)) => Some(OidcSettings { issuer, client_id, client_secret }),
        _ => None,
    })
}

async fn save_settings(db: &sqlx::PgPool, prefix: &str, v: &OidcSettings, by: Uuid) -> ApiResult<()> {
    for (k, val) in [("oidc_issuer", &v.issuer), ("oidc_client_id", &v.client_id), ("oidc_client_secret", &v.client_secret)] {
        sqlx::query(
            "INSERT INTO settings (key, value, updated_by) VALUES ($1, $2, $3)
             ON CONFLICT (key) DO UPDATE SET value = $2, updated_by = $3, updated_at = now()",
        )
        .bind(format!("{prefix}{k}"))
        .bind(val)
        .bind(by)
        .execute(db)
        .await?;
    }
    Ok(())
}

async fn delete_settings(db: &sqlx::PgPool, prefix: &str) -> ApiResult<()> {
    sqlx::query("DELETE FROM settings WHERE key LIKE $1").bind(format!("{prefix}oidc_%")).execute(db).await?;
    Ok(())
}

pub async fn save_pending(db: &sqlx::PgPool, v: &OidcSettings, by: Uuid) -> ApiResult<()> {
    save_settings(db, PENDING, v, by).await
}

pub async fn discard_pending(db: &sqlx::PgPool) -> ApiResult<()> {
    delete_settings(db, PENDING).await
}

/// poposta.env wins when POPOSTA_AUTH_FROM_ENV=true (the way back if the
/// admin UI settings ever lock everyone out).
pub fn env_override() -> bool {
    std::env::var("POPOSTA_AUTH_FROM_ENV").is_ok_and(|v| v == "true" || v == "1")
}

/// The provider settings to start with, and where they came from. `None`
/// means setup mode: no provider yet, the first admin signs in with the
/// setup link from the server log and configures one in the admin UI.
pub async fn startup_settings(cfg: &crate::config::Config, db: &sqlx::PgPool) -> anyhow::Result<(Option<OidcSettings>, &'static str)> {
    let env = OidcSettings { issuer: cfg.oidc_issuer.clone(), client_id: cfg.oidc_client_id.clone(), client_secret: cfg.oidc_client_secret.clone() };
    if !env_override() {
        if let Some(v) = load_settings(db, "").await.map_err(|e| anyhow::anyhow!("{e:?}"))? {
            return Ok((Some(v), "database"));
        }
    }
    if env.issuer.is_empty() || env.client_id.is_empty() {
        if env_override() {
            anyhow::bail!("POPOSTA_AUTH_FROM_ENV is set, but OIDC_ISSUER, OIDC_CLIENT_ID and OIDC_CLIENT_SECRET are not");
        }
        return Ok((None, "setup"));
    }
    Ok((Some(env), "environment"))
}

/// Logs the setup link while no sign-in provider is configured.
pub fn announce_setup(cfg: &crate::config::Config, token: &str) {
    let url = format!("{}/setup/{token}", cfg.public_url.trim_end_matches('/'));
    let line = "=".repeat(72);
    // Into a file the admin reads, not the log (logs get collected and shared).
    if let Some(path) = crate::ops::write_secret(crate::ops::SETUP_LINK_FILE, &format!("{url}\n")) {
        let read = crate::ops::where_is(crate::ops::SETUP_LINK_FILE, &format!("cat {}", path.display()));
        println!(
            "\n{line}\n PoPosta isn't set up yet: it has no sign-in provider.\n\n 1. Open the setup link. It signs you in as the setup admin. It is not\n    in this log: read it on the server with\n\n      {read}\n\n 2. Set everything up. In Admin → System settings → Sign-in provider,\n    enter your OpenID Connect provider and click \"Test sign-in\".\n\n 3. Sign in there with your own account. The first person who signs in\n    becomes the PoPosta admin, and the provider is switched on.\n\n Keep the link private: it works for anyone until step 3. After that it\n stops working; a restart before then makes a new one.\n{line}\n"
        );
        return;
    }
    // Never the link itself into the log (logs get collected and shared).
    println!(
        "\n{line}\n PoPosta isn't set up yet: it has no sign-in provider, and the setup link\n could not be written to POPOSTA_STATE_DIR. Make a sign-in link on the\n server instead:\n\n      poposta-server sign-in-link\n{line}\n"
    );
}

pub(crate) const SETUP_ISSUER: &str = "poposta:setup";
const SETUP_SESSION_DAYS: i64 = 1;

/// Setup mode only: the setup link (file or server log) signs in the setup admin
/// without a provider, so they can configure one. The first person to sign
/// in with the provider takes over from the setup admin (see `firstadmin`).
pub async fn setup_login(
    State(s): State<AppState>,
    meta: ClientMeta,
    jar: CookieJar,
    axum::extract::Path(token): axum::extract::Path<String>,
) -> ApiResult<Response> {
    let valid = s.oidc.is_setup_mode() && ct_eq(hash_token(&token).as_bytes(), s.setup_token_hash.as_bytes());
    if !valid {
        return Ok(Redirect::to("/login").into_response());
    }
    let user_id = crate::firstadmin::setup_user(&s.db).await?;
    sqlx::query("UPDATE users SET last_login = now() WHERE id = $1").bind(user_id).execute(&s.db).await?;
    crate::admin::audit(&s.db, Some(user_id), None, "auth.setup_login", None, Some(&client_line(&meta)), "web").await?;
    let jar = start_session(&s, jar, user_id, None, &meta, SETUP_SESSION_DAYS).await?;
    Ok((jar, Redirect::to("/admin/system")).into_response())
}

/// A one-time sign-in link made over MCP (browser_sign_in_link): signs its
/// admin in for a day, with or without a sign-in provider.
pub async fn link_login(
    State(s): State<AppState>,
    meta: ClientMeta,
    jar: CookieJar,
    axum::extract::Path(token): axum::extract::Path<String>,
) -> ApiResult<Response> {
    let Some((user_id, return_to)) = crate::adminkeys::take_link(&s.db, &token).await? else {
        return Ok(Redirect::to("/login").into_response());
    };
    let detail = client_line(&meta);
    crate::admin::audit(&s.db, Some(user_id), None, "auth.login_link", None, Some(&detail), "web").await?;
    let jar = start_session(&s, jar, user_id, None, &meta, SETUP_SESSION_DAYS).await?;
    Ok((jar, Redirect::to(&local_path(&return_to).unwrap_or_else(|| "/".into()))).into_response())
}

/// Constant-time comparison for the setup token hash.
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Shown instead of the provider redirect while PoPosta is in setup mode.
fn setup_mode_page() -> Response {
    let (where_, cmd) = match crate::ops::state_dir() {
        Some(_) => ("left a setup link for the admin", crate::ops::where_is(crate::ops::SETUP_LINK_FILE, "")),
        None => ("printed a setup link in its log", "docker logs poposta".to_string()),
    };
    let body = format!(
        r#"<!doctype html><meta charset="utf-8"><title>PoPosta setup</title>
<meta name="viewport" content="width=device-width,initial-scale=1">
<body style="font-family:system-ui,sans-serif;max-width:34rem;margin:15vh auto;padding:0 1.5rem;line-height:1.5">
<h1 style="font-size:1.4rem">PoPosta isn't set up yet</h1>
<p>No sign-in provider is configured yet. The server {where_}. On the server, run:</p>
<pre style="background:#f3f3f3;padding:.75rem;border-radius:6px">{cmd}</pre>
<p>Open the link, then add your sign-in provider under
<b>Admin → System settings</b> and click <b>Test sign-in</b>. The first person
who signs in there becomes the PoPosta admin.</p></body>"#
    );
    (axum::http::StatusCode::SERVICE_UNAVAILABLE, axum::response::Html(body)).into_response()
}

pub(crate) fn random_token() -> String {
    let mut b = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut b);
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

pub fn hash_token(t: &str) -> String {
    let d = Sha256::digest(t.as_bytes());
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// A path on this site to go to after signing in, or None. Browsers read
/// `/\evil.com` like `//evil.com`, so a prefix check is not enough: the
/// path must stay on the same origin once resolved.
pub fn local_path(r: &str) -> Option<String> {
    if !r.starts_with('/') || r.contains('\\') || r.chars().any(char::is_control) {
        return None;
    }
    let base = url::Url::parse("https://poposta.invalid/").ok()?;
    let u = base.join(r).ok()?;
    (u.origin() == base.origin()).then(|| format!("{}{}", u.path(), u.query().map(|q| format!("?{q}")).unwrap_or_default()))
}

/// Ties a sign-in to the browser that started it: the provider's answer is
/// accepted only together with this cookie, so nobody can hand a victim the
/// end of their own sign-in (and log them into the wrong account).
const LOGIN_COOKIE: &str = "poposta_login";

fn login_cookie(s: &AppState, jar: CookieJar, state: &str) -> CookieJar {
    jar.add(
        Cookie::build((LOGIN_COOKIE, state.to_string()))
            .path("/auth/")
            .http_only(true)
            .same_site(SameSite::Lax)
            .secure(s.cfg.secure_cookies)
            .max_age(time::Duration::minutes(15))
            .build(),
    )
}

#[derive(Deserialize)]
pub struct LoginQuery {
    return_to: Option<String>,
    /// Set when we sent the browser here from another address.
    #[serde(default)]
    moved: Option<String>,
}

/// Where to start the sign-in when the browser is at another of the server's
/// names, e.g. an app installed before the public URL changed. The provider
/// returns to the public URL, and a cookie set at the other name would be
/// missing there.
fn login_elsewhere(public_url: &str, host: &str, return_to: Option<&str>) -> Option<String> {
    let base = url::Url::parse(public_url).ok()?;
    let here = url::Url::parse(&format!("{}://{host}/", base.scheme())).ok()?;
    if here.origin() == base.origin() {
        return None;
    }
    let mut to = base.join("/auth/login").ok()?;
    if let Some(r) = return_to.and_then(local_path) {
        to.query_pairs_mut().append_pair("return_to", &r);
    }
    to.query_pairs_mut().append_pair("moved", "1");
    Some(to.into())
}

pub async fn login(State(s): State<AppState>, headers: axum::http::HeaderMap, jar: CookieJar, Query(q): Query<LoginQuery>) -> ApiResult<Response> {
    let Some(oidc) = s.oidc.get() else { return Ok(setup_mode_page()) };
    // Only once: behind a proxy that rewrites Host, the name never matches.
    if q.moved.is_none() {
        let host = headers.get(axum::http::header::HOST).and_then(|v| v.to_str().ok());
        if let Some(to) = host.and_then(|h| login_elsewhere(&s.cfg.public_url, h, q.return_to.as_deref())) {
            return Ok(Redirect::to(&to).into_response());
        }
    }
    let (url, csrf, nonce, verifier) = oidc.authorize();
    store_login_state(&s, &csrf, &nonce, &verifier, q.return_to.as_deref().and_then(local_path), "login").await?;
    Ok((login_cookie(&s, jar, csrf.secret()), Redirect::to(url.as_str())).into_response())
}

async fn store_login_state(s: &AppState, csrf: &CsrfToken, nonce: &Nonce, verifier: &PkceCodeVerifier, return_to: Option<String>, purpose: &str) -> ApiResult<()> {
    sqlx::query("DELETE FROM login_states WHERE created_at < now() - interval '15 minutes'")
        .execute(&s.db)
        .await?;
    sqlx::query("INSERT INTO login_states (state, pkce_verifier, nonce, return_to, purpose) VALUES ($1, $2, $3, $4, $5)")
        .bind(csrf.secret())
        .bind(verifier.secret())
        .bind(nonce.secret())
        .bind(return_to)
        .bind(purpose)
        .execute(&s.db)
        .await?;
    Ok(())
}

fn system_page_with(key: &str, value: &str) -> Response {
    let v: String = url::form_urlencoded::byte_serialize(value.as_bytes()).collect();
    Redirect::to(&format!("/admin/system?{key}={v}")).into_response()
}

const LAST_TEST: &str = "auth.last_test";

#[derive(serde::Serialize, Deserialize)]
struct StoredTest {
    at: chrono::DateTime<chrono::Utc>,
    ok: bool,
    message: String,
    issuer: String,
    client_id: String,
}

/// The latest test sign-in. Before the first recorded test, the latest
/// activation from the audit log stands in (it was a passed test).
pub async fn last_test(db: &sqlx::PgPool) -> ApiResult<Option<poposta_api_types::AuthTest>> {
    let stored: Option<(String,)> = sqlx::query_as("SELECT value FROM settings WHERE key = $1").bind(LAST_TEST).fetch_optional(db).await?;
    let t = match stored.and_then(|(v,)| serde_json::from_str::<StoredTest>(&v).ok()) {
        Some(t) => t,
        None => {
            let row: Option<(chrono::DateTime<chrono::Utc>, Option<String>, Option<String>)> = sqlx::query_as(
                "SELECT a.at, a.reason, u.email FROM audit_log a LEFT JOIN users u ON u.id = a.principal_id
                 WHERE a.action = 'auth.settings_activated' ORDER BY a.id DESC LIMIT 1",
            )
            .fetch_optional(db)
            .await?;
            let Some((at, reason, email)) = row else { return Ok(None) };
            let reason = reason.unwrap_or_default();
            let (issuer, client_id) = reason.split_once(" · ").unwrap_or((&reason, ""));
            StoredTest {
                at,
                ok: true,
                message: format!("Signed in as {}; settings activated", email.unwrap_or_else(|| "an admin".into())),
                issuer: issuer.to_string(),
                client_id: client_id.to_string(),
            }
        }
    };
    Ok(Some(poposta_api_types::AuthTest { at: t.at.timestamp_millis(), ok: t.ok, message: t.message, issuer: t.issuer, client_id: t.client_id }))
}

async fn record_test(db: &sqlx::PgPool, by: Option<Uuid>, v: &OidcSettings, ok: bool, message: &str) -> ApiResult<()> {
    let t = StoredTest { at: chrono::Utc::now(), ok, message: message.to_string(), issuer: v.issuer.clone(), client_id: v.client_id.clone() };
    sqlx::query(
        "INSERT INTO settings (key, value, updated_by) VALUES ($1, $2, $3)
         ON CONFLICT (key) DO UPDATE SET value = $2, updated_by = $3, updated_at = now()",
    )
    .bind(LAST_TEST)
    .bind(serde_json::to_string(&t).map_err(anyhow::Error::from)?)
    .bind(by)
    .execute(db)
    .await?;
    Ok(())
}

/// Records a failed test and shows the reason on the system page.
async fn test_failed(s: &AppState, by: Option<Uuid>, v: &OidcSettings, message: String) -> ApiResult<Response> {
    record_test(&s.db, by, v, false, &message).await?;
    Ok(system_page_with("auth_error", &message))
}

/// Admin: test sign-in. With pending settings it tries those (and activates
/// them if it works); otherwise it re-checks the live provider, e.g. after a
/// change on the provider side.
pub async fn test_login(State(s): State<AppState>, jar: CookieJar, user: CurrentUser) -> ApiResult<Response> {
    if !user.is_admin {
        return Err(AppError::Forbidden("PoPosta admin rights required".into()));
    }
    let (oidc, purpose) = match load_settings(&s.db, PENDING).await? {
        Some(pending) => match Oidc::discover(pending.clone(), &s.cfg.public_url, 0).await {
            Ok(o) => (std::sync::Arc::new(o), "test"),
            Err(e) => return test_failed(&s, Some(user.id), &pending, format!("Provider check failed: {e}")).await,
        },
        None => match s.oidc.get() {
            Some(live) => (live, "check"),
            None => return Ok(system_page_with("auth_error", "Enter your sign-in provider's settings first.")),
        },
    };
    let (url, csrf, nonce, verifier) = oidc.authorize();
    store_login_state(&s, &csrf, &nonce, &verifier, None, purpose).await?;
    Ok((login_cookie(&s, jar, csrf.secret()), Redirect::to(url.as_str())).into_response())
}

/// Finishes a re-check of the live provider; changes nothing but the record.
async fn finish_check(s: &AppState, code: String, verifier: String, nonce: String) -> ApiResult<Response> {
    let Some(oidc) = s.oidc.get() else {
        return Ok(system_page_with("auth_error", "No sign-in provider is active."));
    };
    let who = match oidc.identify(code, verifier, nonce).await {
        Ok(w) => w,
        Err(e) => return test_failed(s, None, &oidc.settings, format!("Test sign-in failed: {e}")).await,
    };
    let by: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM users WHERE lower(email) = $1").bind(&who.email).fetch_optional(&s.db).await?;
    let by = by.map(|r| r.0);
    if !who.verified {
        let msg = format!("Signed in as {}, but the provider does not mark the email as verified; invitations and re-linking need it.", who.email);
        return test_failed(s, by, &oidc.settings, msg).await;
    }
    record_test(&s.db, by, &oidc.settings, true, &format!("Signed in as {}", who.email)).await?;
    Ok(Redirect::to("/admin/system?auth=tested").into_response())
}

/// Finishes a test sign-in. The pending settings go live only if the person
/// who signed in is a PoPosta admin, or becomes the first admin because there
/// is none yet (so nobody can be locked out). The browser is then signed in
/// as that person.
async fn finish_test(s: &AppState, jar: CookieJar, meta: &ClientMeta, code: String, verifier: String, nonce: String) -> ApiResult<Response> {
    let Some(pending) = load_settings(&s.db, PENDING).await? else {
        return Ok(system_page_with("auth_error", "The new settings were discarded meanwhile."));
    };
    let oidc = match Oidc::discover(pending.clone(), &s.cfg.public_url, 0).await {
        Ok(o) => o,
        Err(e) => return test_failed(s, None, &pending, format!("Provider check failed: {e}")).await,
    };
    let who = match oidc.identify(code, verifier, nonce).await {
        Ok(w) => w,
        Err(e) => return test_failed(s, None, &pending, format!("Test sign-in failed: {e}")).await,
    };
    if !who.verified {
        let msg = format!("{} is not a verified email at the provider; turn on verified email (or user info in the ID token).", who.email);
        return test_failed(s, None, &pending, msg).await;
    }
    let admin: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM users WHERE lower(email) = $1 AND is_admin AND kind = 'person'")
        .bind(&who.email)
        .fetch_optional(&s.db)
        .await?;
    let first = !crate::firstadmin::any_admin(&s.db).await?;
    if admin.is_none() && !first {
        let msg = format!("Signed in as {}, which is not a PoPosta admin here. Test with an admin's email so someone can still manage PoPosta.", who.email);
        return test_failed(s, None, &pending, msg).await;
    }
    let old = s.oidc.settings();
    if old.issuer != pending.issuer || old.client_id != pending.client_id {
        // Refresh tokens belong to the old provider/client: stop checking them
        // (sessions stay valid until they expire).
        sqlx::query("UPDATE sessions SET idp_refresh_token = NULL").execute(&s.db).await?;
    }
    let id = upsert_user(s, &pending.issuer, &who.subject, &who.email, who.verified, &who.name, true).await?;
    save_settings(&s.db, "", &pending, id).await?;
    delete_settings(&s.db, PENDING).await?;
    s.oidc.set(oidc, "database");
    // Setup mode is over: the setup link no longer works.
    crate::ops::remove_state_file(crate::ops::SETUP_LINK_FILE);
    let done = if first { format!("Signed in as {}, now the PoPosta admin; settings activated", who.email) } else { format!("Signed in as {}; settings activated", who.email) };
    record_test(&s.db, Some(id), &pending, true, &done).await?;
    crate::admin::audit(&s.db, Some(id), None, "auth.settings_activated", None, Some(&format!("{} · {}", pending.issuer, pending.client_id)), "web").await?;
    tracing::info!(issuer = %pending.issuer, "sign-in provider settings activated");
    let jar = start_session(s, jar, id, who.refresh, meta, SESSION_DAYS).await?;
    Ok((jar, Redirect::to("/admin/system?auth=activated")).into_response())
}

#[derive(Deserialize)]
pub struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

pub async fn callback(State(s): State<AppState>, meta: ClientMeta, jar: CookieJar, Query(q): Query<CallbackQuery>) -> ApiResult<Response> {
    if let Some(e) = q.error {
        // A provider error during a test sign-in is a test result too.
        if let Some(state) = &q.state {
            let row: Option<(String,)> =
                sqlx::query_as("DELETE FROM login_states WHERE state = $1 AND purpose IN ('test', 'check') RETURNING purpose")
                    .bind(state)
                    .fetch_optional(&s.db)
                    .await?;
            if let Some((purpose,)) = row {
                let tested = match purpose.as_str() {
                    "test" => load_settings(&s.db, PENDING).await?,
                    _ => None,
                }
                .unwrap_or_else(|| s.oidc.settings());
                let detail = q.error_description.as_deref().map(|d| format!(": {d}")).unwrap_or_default();
                return test_failed(&s, None, &tested, format!("The provider refused the test sign-in ({e}){detail}")).await;
            }
        }
        return Ok(retry_page(&format!("The sign-in provider answered: {e}")));
    }
    let (Some(code), Some(state)) = (q.code, q.state) else {
        return Ok(retry_page("The sign-in provider's answer was incomplete."));
    };
    let same_browser = jar.get(LOGIN_COOKIE).is_some_and(|c| ct_eq(c.value().as_bytes(), state.as_bytes()));
    let jar = jar.remove(Cookie::build(LOGIN_COOKIE).path("/auth/").http_only(true).same_site(SameSite::Lax).secure(s.cfg.secure_cookies).build());
    if !same_browser {
        return Ok(retry_page("This sign-in was started in another browser or has expired."));
    }
    let row: Option<(String, String, Option<String>, String)> =
        sqlx::query_as("DELETE FROM login_states WHERE state = $1 RETURNING pkce_verifier, nonce, return_to, purpose")
            .bind(&state)
            .fetch_optional(&s.db)
            .await?;
    let Some((verifier, nonce, return_to, purpose)) = row else {
        return Ok(retry_page("This sign-in has expired."));
    };
    if purpose == "test" {
        return finish_test(&s, jar, &meta, code, verifier, nonce).await;
    }
    if purpose == "check" {
        return finish_check(&s, code, verifier, nonce).await;
    }
    let oidc = s.oidc.get().ok_or_else(|| AppError::BadRequest("No sign-in provider is active".into()))?;
    let who = match oidc.identify(code, verifier, nonce).await {
        Ok(w) => w,
        Err(e) => {
            let detail = format!("{e} · {}", client_line(&meta));
            crate::admin::audit(&s.db, None, None, "auth.login_failed", None, Some(&detail), "web").await?;
            return Ok(retry_page(&format!("{e}")));
        }
    };
    let (subject, email, verified, name, refresh) = (who.subject, who.email, who.verified, who.name, who.refresh);

    if !verified {
        crate::admin::audit(&s.db, None, None, "auth.login_refused", None, Some(&format!("{email}: email not verified · {}", client_line(&meta))), "web").await?;
    }
    let user_id = match upsert_user(&s, &oidc.settings.issuer, &subject, &email, verified, &name, first_admin_named(&email)).await {
        Ok(id) => id,
        Err(AppError::Forbidden(msg)) => {
            if verified {
                crate::admin::audit(&s.db, None, None, "auth.login_refused", None, Some(&format!("{email}: not invited · {}", client_line(&meta))), "web").await?;
            }
            return Ok((axum::http::StatusCode::FORBIDDEN, axum::response::Html(refused_page(&msg))).into_response());
        }
        Err(e) => return Err(e),
    };
    let jar = start_session(&s, jar, user_id, refresh, &meta, SESSION_DAYS).await?;
    let detail = format!("{email} · {}", client_line(&meta));
    crate::admin::audit(&s.db, Some(user_id), None, "auth.login", None, Some(&detail), "web").await?;
    Ok((jar, Redirect::to(&return_to.as_deref().and_then(local_path).unwrap_or_else(|| "/".into()))).into_response())
}

/// With the sign-in provider set from the environment there is no setup
/// link: POPOSTA_FIRST_ADMIN names who becomes the admin on first sign-in.
/// Without it nobody does; `poposta-server sign-in-link --email` makes one.
fn first_admin_named(email: &str) -> bool {
    std::env::var("POPOSTA_FIRST_ADMIN").is_ok_and(|v| !v.trim().is_empty() && v.trim().eq_ignore_ascii_case(email.trim()))
}

/// People see the callback's answer in their browser, so a failed sign-in
/// gets a page with a way on, not the API's JSON.
fn retry_page(msg: &str) -> Response {
    let body = format!(
        "<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content=\"width=device-width,initial-scale=1\"><title>Sign-in didn't work</title>\
         <body style=\"font:16px/1.5 system-ui,sans-serif;max-width:32em;margin:15vh auto;padding:0 1em\">\
         <h1 style=\"font-size:1.3em\">Sign-in didn't work</h1><p>{}</p><p><a href=\"/login\">Sign in again</a></p>",
        poposta_core::display::escape_html(msg)
    );
    (axum::http::StatusCode::BAD_REQUEST, axum::response::Html(body)).into_response()
}

fn refused_page(msg: &str) -> String {
    format!(
        "<!doctype html><meta charset=utf-8><meta name=viewport content=\"width=device-width\"><title>Sign-in refused</title>\
         <body style=\"font:16px/1.5 system-ui,sans-serif;max-width:32em;margin:15vh auto;padding:0 1em\">\
         <h1 style=\"font-size:1.3em\">Sign-in refused</h1><p>{}</p><form method=post action=\"/auth/logout\"><button>Sign in with another account</button></form>",
        poposta_core::display::escape_html(msg)
    )
}

/// "Firefox on macOS · 100.111.0.7" for the audit log.
fn client_line(meta: &ClientMeta) -> String {
    let browser = poposta_core::useragent::describe(meta.user_agent.as_deref().unwrap_or(""));
    format!("{browser} · {}", meta.ip.as_deref().unwrap_or("unknown IP"))
}

/// Creates a browser session and returns the jar with its cookie.
async fn start_session(s: &AppState, jar: CookieJar, user_id: Uuid, refresh: Option<String>, meta: &ClientMeta, days: i64) -> ApiResult<CookieJar> {
    let raw = random_token();
    sqlx::query(
        "INSERT INTO sessions (id, user_id, client, idp_refresh_token, expires_at, user_agent, ip)
         VALUES ($1, $2, 'web', $3, now() + make_interval(days => $4), $5, $6)",
    )
    .bind(hash_token(&raw))
    .bind(user_id)
    .bind(&refresh)
    .bind(days as i32)
    .bind(&meta.user_agent)
    .bind(&meta.ip)
    .execute(&s.db)
    .await?;
    // Providers like Dex keep one refresh token per user and client: a new
    // login invalidates the previous one. All of the user's sessions share the
    // newest token, so signing in elsewhere never signs this browser out.
    // Only when this sign-in brought a token: a sign-in link or the setup
    // link has none, and copying that would stop the provider check (is this
    // person still allowed?) for all of their sessions.
    if refresh.is_some() {
        sqlx::query("UPDATE sessions SET idp_refresh_token = (SELECT idp_refresh_token FROM sessions WHERE id = $2) WHERE user_id = $1 AND id <> $2")
            .bind(user_id)
            .bind(hash_token(&raw))
            .execute(&s.db)
            .await?;
    }
    let cookie = Cookie::build((SESSION_COOKIE, raw))
        .path("/")
        .http_only(true)
        .same_site(SameSite::Lax)
        .secure(s.cfg.secure_cookies)
        .max_age(time_days(days))
        .build();
    Ok(jar.add(cookie))
}

fn time_days(d: i64) -> time::Duration {
    time::Duration::days(d)
}

/// Finds or creates the user who just signed in with the provider at `issuer`.
/// The first person to sign in while no admin exists becomes the admin and
/// takes over the setup admin (see `firstadmin`).
/// `may_be_first_admin`: this sign-in may make the person the first admin
/// when there is none (the admin's test sign-in, or POPOSTA_FIRST_ADMIN).
/// Someone new gets an account only with a valid invitation (or as the first
/// admin): being able to sign in at the provider is not enough.
async fn upsert_user(s: &AppState, issuer: &str, subject: &str, email: &str, verified: bool, name: &str, may_be_first_admin: bool) -> ApiResult<Uuid> {
    if !verified {
        return Err(AppError::Forbidden(format!("{email} is not a verified email address at the sign-in provider.")));
    }
    let mut tx = s.db.begin().await?;
    crate::firstadmin::lock(&mut tx).await?;
    let first = may_be_first_admin && !crate::firstadmin::admin_exists(&mut tx).await?;
    let setup = crate::firstadmin::setup_id(&mut tx).await?;
    let existing: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM users WHERE oidc_issuer = $1 AND oidc_subject = $2")
        .bind(issuer)
        .bind(subject)
        .fetch_optional(&mut *tx)
        .await?;
    // After a provider change, or for an admin named by email: re-link by verified email.
    let by_email: Option<(Uuid,)> = match (existing, verified) {
        (None, true) => sqlx::query_as("SELECT id FROM users WHERE lower(email) = $1").bind(email).fetch_optional(&mut *tx).await?,
        _ => None,
    };
    if let (None, Some((id,))) = (existing, by_email) {
        // A different identity takes over this row: whoever was signed in
        // with the old one is signed out.
        sqlx::query("DELETE FROM sessions WHERE user_id = $1").bind(id).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM login_links WHERE user_id = $1").bind(id).execute(&mut *tx).await?;
    }
    let invited: (bool,) = sqlx::query_as("SELECT EXISTS (SELECT 1 FROM invites WHERE lower(email) = $1 AND expires_at > now())")
        .bind(email)
        .fetch_one(&mut *tx)
        .await?;
    if existing.or(by_email).is_none() && !first && !invited.0 {
        return Err(AppError::Forbidden(format!(
            "{email} has no PoPosta account here yet. Ask a PoPosta admin or mailbox manager to invite this address."
        )));
    }
    let id = if let Some((id,)) = existing.or(by_email) {
        sqlx::query(
            "UPDATE users SET oidc_issuer = $2, oidc_subject = $3, email = $4, name = $5, last_login = now(), is_admin = is_admin OR $6 WHERE id = $1",
        )
        .bind(id)
        .bind(issuer)
        .bind(subject)
        .bind(email)
        .bind(name)
        .bind(first)
        .execute(&mut *tx)
        .await?;
        id
    } else if let (true, Some(setup)) = (first, setup) {
        // The first admin becomes the setup admin's row: its keys and history.
        // Not its sessions: whoever saw the setup link is signed out.
        sqlx::query("DELETE FROM sessions WHERE user_id = $1").bind(setup).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM login_links WHERE user_id = $1").bind(setup).execute(&mut *tx).await?;
        sqlx::query("UPDATE users SET oidc_issuer = $2, oidc_subject = $3, email = $4, name = $5, last_login = now(), is_admin = true WHERE id = $1")
            .bind(setup)
            .bind(issuer)
            .bind(subject)
            .bind(email)
            .bind(name)
            .execute(&mut *tx)
            .await?;
        setup
    } else {
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO users (id, oidc_issuer, oidc_subject, email, name, is_admin, last_login) VALUES ($1,$2,$3,$4,$5,$6,now())")
            .bind(id)
            .bind(issuer)
            .bind(subject)
            .bind(email)
            .bind(name)
            .bind(first)
            .execute(&mut *tx)
            .await?;
        id
    };
    if first {
        crate::firstadmin::hand_over(&mut tx, setup, id).await?;
    }
    tx.commit().await?;
    if first {
        tracing::info!(%email, "first sign-in: now the PoPosta admin");
        crate::admin::audit(&s.db, Some(id), None, "user.admin_granted", None, Some(&format!("{email}: first sign-in")), "web").await?;
    }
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

pub async fn logout(State(s): State<AppState>, meta: ClientMeta, jar: CookieJar) -> ApiResult<Response> {
    if let Some(c) = jar.get(SESSION_COOKIE) {
        let ended: Option<(Uuid,)> = sqlx::query_as("DELETE FROM sessions WHERE id = $1 RETURNING user_id")
            .bind(hash_token(c.value()))
            .fetch_optional(&s.db)
            .await?;
        if let Some((user_id,)) = ended {
            crate::admin::audit(&s.db, Some(user_id), None, "auth.logout", None, Some(&client_line(&meta)), "web").await?;
        }
    }
    let jar = jar.remove(Cookie::build(SESSION_COOKIE).path("/").http_only(true).same_site(SameSite::Lax).secure(s.cfg.secure_cookies).build());
    Ok((jar, Redirect::to("/login")).into_response())
}

/// GET /auth/logout: a link elsewhere must not sign anyone out, so this only
/// asks; the button posts to the real sign-out.
pub async fn logout_page() -> Response {
    let html = "<!doctype html><meta charset=utf-8><meta name=viewport content=\"width=device-width\"><title>Sign out</title>\
         <body style=\"font:16px/1.5 system-ui,sans-serif;max-width:32em;margin:15vh auto;padding:0 1em\">\
         <h1 style=\"font-size:1.3em\">Sign out of PoPosta?</h1>\
         <form method=post action=\"/auth/logout\"><button>Sign out</button> <a href=\"/\">Cancel</a></form>";
    ([(axum::http::header::CACHE_CONTROL, "no-store")], axum::response::Html(html)).into_response()
}

/// The signed-in user, resolved from the session cookie.
#[derive(Clone, Debug)]
pub struct CurrentUser {
    pub id: Uuid,
    pub email: String,
    pub name: String,
    pub is_admin: bool,
    /// The session's id (hash of the cookie token); empty for bots.
    pub session_id: String,
    /// Signed in with a bot key, not a browser session.
    pub is_bot: bool,
    /// A bot's admin permissions (empty for people: `is_admin` covers them).
    pub scopes: Vec<poposta_api_types::BotScope>,
}

/// Browser and address of the client, for the admin's session list.
#[derive(Clone, Debug, Default)]
pub struct ClientMeta {
    pub user_agent: Option<String>,
    pub ip: Option<String>,
}

impl ClientMeta {
    pub fn from_parts(parts: &Parts) -> Self {
        let user_agent = parts
            .headers
            .get(axum::http::header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .map(|v| v.chars().take(400).collect());
        let peer = parts.extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0.ip());
        // X-Forwarded-For counts only from a proxy in POPOSTA_TRUSTED_PROXIES,
        // the same rule private web mode uses; anyone else could write anything.
        let xff = crate::webaccess::forwarded_for(&parts.headers);
        let ip = match (peer, crate::webaccess::global()) {
            (Some(p), Some(w)) => Some(w.client(p, xff.as_deref()).to_string()),
            (Some(p), None) => Some(p.to_canonical().to_string()),
            (None, _) => None,
        };
        ClientMeta { user_agent, ip }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for ClientMeta {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(ClientMeta::from_parts(parts))
    }
}

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, s: &AppState) -> Result<Self, Self::Rejection> {
        // Bots and API keys: "Authorization: Bearer ppb_…".
        if let Some(key) = parts
            .headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
        {
            return crate::bots::authenticate(&s.db, key.trim()).await;
        }
        let jar = CookieJar::from_headers(&parts.headers);
        let token = jar.get(SESSION_COOKIE).map(|c| c.value().to_string()).ok_or(AppError::Unauthorized)?;
        let session_id = hash_token(&token);
        let row: Option<(Uuid, String, String, bool, bool)> = sqlx::query_as(
            "SELECT u.id, u.email, u.name, u.is_admin, s.last_seen_at < now() - interval '1 minute'
             FROM sessions s JOIN users u ON u.id = s.user_id
             WHERE s.id = $1 AND s.expires_at > now() AND s.last_seen_at > now() - make_interval(days => $2)",
        )
        .bind(&session_id)
        .bind(IDLE_DAYS as i32)
        .fetch_optional(&s.db)
        .await?;
        let (id, email, name, is_admin, stale) = row.ok_or(AppError::Unauthorized)?;
        if stale {
            // "Last used" for the session list, written at most once a minute.
            let meta = ClientMeta::from_parts(parts);
            sqlx::query(
                "UPDATE sessions SET last_seen_at = now(), ip = COALESCE($2, ip), user_agent = COALESCE($3, user_agent) WHERE id = $1",
            )
            .bind(&session_id)
            .bind(&meta.ip)
            .bind(&meta.user_agent)
            .execute(&s.db)
            .await?;
        }
        Ok(CurrentUser { id, email, name, is_admin, session_id, is_bot: false, scopes: Vec::new() })
    }
}

impl CurrentUser {
    /// A PoPosta admin, or a bot with this admin permission.
    pub fn may(&self, scope: poposta_api_types::BotScope) -> bool {
        self.is_admin || self.scopes.contains(&scope)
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
    let Some(oidc) = s.oidc.get() else { return Ok(()) };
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
        let req = match oidc.client.exchange_refresh_token(&rt) {
            Ok(r) => r,
            Err(_) => continue,
        };
        match req.request_async(&oidc.http).await {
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

#[cfg(test)]
mod tests {
    use super::{local_path, login_elsewhere};

    #[test]
    fn sign_in_starts_at_the_public_url() {
        let public = "https://inbox.example.com";
        assert_eq!(login_elsewhere(public, "inbox.example.com", Some("/i/all")), None);
        assert_eq!(login_elsewhere(public, "INBOX.example.com:443", None), None);
        assert_eq!(login_elsewhere("http://localhost:3000", "localhost:3000", None), None);
        assert_eq!(
            login_elsewhere(public, "mail.example.com", Some("/i/all?q=a&b=c")).as_deref(),
            Some("https://inbox.example.com/auth/login?return_to=%2Fi%2Fall%3Fq%3Da%26b%3Dc&moved=1")
        );
        // Only paths on this site are passed on.
        assert_eq!(login_elsewhere(public, "mail.example.com", Some("//evil.com")).as_deref(), Some("https://inbox.example.com/auth/login?moved=1"));
    }

    #[test]
    fn return_paths_stay_here() {
        assert_eq!(local_path("/inbox/sales?x=1").as_deref(), Some("/inbox/sales?x=1"));
        assert_eq!(local_path("/").as_deref(), Some("/"));
        for bad in ["//evil.com", "/\\evil.com", "/\\/evil.com", "https://evil.com", "evil.com", "/\tevil", "/%0d%0aSet-Cookie:x"] {
            assert!(local_path(bad).is_none_or(|p| p.starts_with('/') && !p.starts_with("//")), "{bad}");
        }
        assert!(local_path("//evil.com").is_none());
        assert!(local_path("/\\evil.com").is_none());
    }
}

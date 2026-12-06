//! Built-in HTTPS: when POPOSTA_PUBLIC_URL is https://, PoPosta listens on
//! port 443 itself and gets (and renews) its certificate from Let's Encrypt
//! over that same port (TLS-ALPN-01), so an install needs nothing but the
//! public URL and port 443 reachable from the internet. Behind a reverse
//! proxy that terminates TLS, set POPOSTA_TLS=off.
//!
//! The plain HTTP listener (LEPTOS_SITE_ADDR, :3000) stays for the local
//! health check and sends everyone else to the HTTPS address.

use axum::extract::Request;
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use futures::StreamExt;
use std::net::SocketAddr;

pub struct TlsConfig {
    pub domain: String,
    pub addr: SocketAddr,
    pub cache_dir: String,
    pub contact: Option<String>,
    pub staging: bool,
}

impl TlsConfig {
    /// Built-in HTTPS for an https:// public URL, unless POPOSTA_TLS=off.
    pub fn from_env(public_url: &str) -> anyhow::Result<Option<TlsConfig>> {
        let mode = std::env::var("POPOSTA_TLS").unwrap_or_else(|_| "auto".into()).to_lowercase();
        if mode == "off" || !public_url.starts_with("https://") {
            return Ok(None);
        }
        let u = url::Url::parse(public_url)?;
        let domain = u.host_str().ok_or_else(|| anyhow::anyhow!("POPOSTA_PUBLIC_URL has no host name"))?.to_string();
        if domain.parse::<std::net::IpAddr>().is_ok() || domain == "localhost" {
            anyhow::bail!("built-in HTTPS needs a public DNS name in POPOSTA_PUBLIC_URL, not {domain} (or set POPOSTA_TLS=off)");
        }
        let default_dir = if std::path::Path::new("/data").is_dir() { "/data/acme" } else { "acme" };
        Ok(Some(TlsConfig {
            domain,
            addr: std::env::var("POPOSTA_HTTPS_ADDR").unwrap_or_else(|_| "0.0.0.0:443".into()).parse()?,
            cache_dir: std::env::var("POPOSTA_ACME_DIR").unwrap_or_else(|_| default_dir.into()),
            contact: std::env::var("POPOSTA_ACME_EMAIL").ok().filter(|e| e.contains('@')),
            staging: std::env::var("POPOSTA_ACME_STAGING").is_ok_and(|v| v == "true"),
        }))
    }
}

/// Serves `app` over HTTPS with a Let's Encrypt certificate.
pub async fn serve(cfg: TlsConfig, app: axum::Router) -> anyhow::Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    std::fs::create_dir_all(&cfg.cache_dir)?;
    let mut state = rustls_acme::AcmeConfig::new([cfg.domain.clone()])
        .contact(cfg.contact.iter().map(|e| format!("mailto:{e}")))
        .cache(rustls_acme::caches::DirCache::new(cfg.cache_dir.clone()))
        .directory_lets_encrypt(!cfg.staging)
        .state();
    let acceptor = state.axum_acceptor(state.default_rustls_config());
    let domain = cfg.domain.clone();
    tokio::spawn(async move {
        while let Some(event) = state.next().await {
            match event {
                Ok(ok) => tracing::info!(domain = %domain, event = ?ok, "certificate"),
                Err(err) => tracing::warn!(domain = %domain, error = %err, "certificate: Let's Encrypt could not issue or renew it (is port 443 reachable from the internet and the DNS name pointing here?)"),
            }
        }
    });
    tracing::info!("PoPosta listening on https://{} ({})", cfg.domain, cfg.addr);
    axum_server::bind(cfg.addr)
        .acceptor(acceptor)
        .serve(app.into_make_service_with_connect_info::<SocketAddr>())
        .await?;
    Ok(())
}

/// On the plain HTTP listener: the health check and local tools stay, the
/// rest goes to the HTTPS address.
pub async fn redirect_to_https(public_url: axum::extract::State<String>, req: Request, next: Next) -> Response {
    let host = req.headers().get(axum::http::header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    let host = host.rsplit_once(':').map(|(h, _)| h).unwrap_or(host);
    let local = matches!(host, "localhost" | "127.0.0.1" | "[::1]" | "");
    if local || req.uri().path() == "/healthz" {
        return next.run(req).await;
    }
    let path = req.uri().path_and_query().map(|p| p.as_str()).unwrap_or("/");
    Redirect::permanent(&format!("{}{path}", public_url.0.trim_end_matches('/'))).into_response()
}

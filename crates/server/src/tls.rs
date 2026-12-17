//! Built-in HTTPS: when POPOSTA_PUBLIC_URL is https://, PoPosta listens on
//! port 443 itself and gets (and renews) its certificate from Let's Encrypt
//! over that same port (TLS-ALPN-01), so an install needs nothing but the
//! public URL and port 443 reachable from the internet. Behind a reverse
//! proxy that terminates TLS, set POPOSTA_TLS=off.
//!
//! The plain HTTP listener (LEPTOS_SITE_ADDR, :3000) stays for the local
//! health check and sends everyone else to the HTTPS address.
//!
//! The same certificate becomes Stalwart's default one, so SMTP presents a
//! trusted certificate. That needs Stalwart's hostname in it: when people
//! open PoPosta under another name (inbox.example.com, with the mail server
//! at mail.example.com), the certificate covers both.
//!
//! MTA-STS: the certificate also covers `mta-sts.<domain>` for every mail
//! domain whose mta-sts name points here, and PoPosta serves Stalwart's
//! policy at `https://mta-sts.<domain>/.well-known/mta-sts.txt`.

use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use futures::StreamExt;
use poposta_stalwart::Stalwart;
use rustls_acme::caches::DirCache;
use rustls_acme::{AccountCache, CertCache};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use tokio::sync::mpsc;

pub struct TlsConfig {
    pub domain: String,
    /// More names for the certificate, see `extra_names`.
    pub extra_names: Vec<String>,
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
            extra_names: Vec::new(),
            addr: std::env::var("POPOSTA_HTTPS_ADDR").unwrap_or_else(|_| "0.0.0.0:443".into()).parse()?,
            cache_dir: std::env::var("POPOSTA_ACME_DIR").unwrap_or_else(|_| default_dir.into()),
            contact: std::env::var("POPOSTA_ACME_EMAIL").ok().filter(|e| e.contains('@')),
            staging: std::env::var("POPOSTA_ACME_STAGING").is_ok_and(|v| v == "true"),
        }))
    }
}

async fn resolve(name: &str) -> Vec<IpAddr> {
    match tokio::net::lookup_host((name, 443)).await {
        Ok(addrs) => addrs.map(|a| a.ip()).collect(),
        Err(_) => Vec::new(),
    }
}

/// Whether a name that resolves to `there` leads to this server (`here`).
/// Every address has to: Let's Encrypt may try any of them.
fn points_here(there: &[IpAddr], here: &[IpAddr]) -> bool {
    !there.is_empty() && there.iter().all(|ip| here.contains(ip))
}

/// The names the certificate needs besides `host`, the public URL's: the
/// mail server's hostname if it is another one, and the mta-sts names.
/// Names that don't point to the same address as `host` are left out: Let's
/// Encrypt would refuse the whole certificate. Read at start: restart
/// PoPosta after publishing one of these records.
pub async fn extra_names(st: &Stalwart, host: &str) -> Vec<String> {
    let here = resolve(host).await;
    if here.is_empty() {
        return Vec::new();
    }
    let mut names = Vec::new();
    match st.hostname().await {
        Ok(mail) if mail.eq_ignore_ascii_case(host) => {}
        Ok(mail) if points_here(&resolve(&mail).await, &here) => names.push(mail),
        Ok(mail) => tracing::warn!("certificate: the mail server's name {mail} does not point to the same address as {host}, so the certificate leaves it out and the mail server gets no trusted certificate. Fix its DNS record and restart PoPosta"),
        Err(e) => tracing::warn!(error = %e, "certificate: could not read the mail server's name; if it differs from {host}, restart PoPosta"),
    }
    names.extend(mta_sts_names(st, host, &here).await);
    names
}

/// `mta-sts.<domain>` for each mail domain whose mta-sts name points here.
async fn mta_sts_names(st: &Stalwart, host: &str, here: &[IpAddr]) -> Vec<String> {
    let domains = match st.domains().await {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!(error = %e, "MTA-STS: could not list the mail domains");
            return Vec::new();
        }
    };
    let mut names = Vec::new();
    for (_, domain) in domains {
        let name = format!("mta-sts.{}", domain.to_lowercase());
        if points_here(&resolve(&name).await, here) {
            names.push(name);
        } else {
            tracing::info!(name = %name, "MTA-STS: not served here (publish {name} as a CNAME to {host} and restart PoPosta)");
        }
    }
    names
}

/// The certificate cache on disk, which also hands every certificate it
/// loads or stores to `tx` (for Stalwart).
struct SharingCache {
    dir: DirCache<String>,
    tx: mpsc::UnboundedSender<Vec<u8>>,
}

#[async_trait::async_trait]
impl CertCache for SharingCache {
    type EC = std::io::Error;
    async fn load_cert(&self, domains: &[String], directory_url: &str) -> Result<Option<Vec<u8>>, Self::EC> {
        let cert = self.dir.load_cert(domains, directory_url).await?;
        if let Some(pem) = &cert {
            let _ = self.tx.send(pem.clone());
        }
        Ok(cert)
    }
    async fn store_cert(&self, domains: &[String], directory_url: &str, cert: &[u8]) -> Result<(), Self::EC> {
        self.dir.store_cert(domains, directory_url, cert).await?;
        let _ = self.tx.send(cert.to_vec());
        Ok(())
    }
}

#[async_trait::async_trait]
impl AccountCache for SharingCache {
    type EA = std::io::Error;
    async fn load_account(&self, contact: &[String], directory_url: &str) -> Result<Option<Vec<u8>>, Self::EA> {
        self.dir.load_account(contact, directory_url).await
    }
    async fn store_account(&self, contact: &[String], directory_url: &str, account: &[u8]) -> Result<(), Self::EA> {
        self.dir.store_account(contact, directory_url, account).await
    }
}

/// The cached PEM (private key, then the chain) as (key, chain).
fn split_pem(pem: &[u8]) -> Option<(String, String)> {
    let text = std::str::from_utf8(pem).ok()?;
    let end = "-----END PRIVATE KEY-----";
    let (key, chain) = text.split_at(text.find(end)? + end.len());
    let chain = chain.trim();
    chain.starts_with("-----BEGIN CERTIFICATE-----").then(|| (format!("{}\n", key.trim()), format!("{chain}\n")))
}

/// Copies each certificate to Stalwart as its default (SMTP) certificate.
fn share_with_stalwart(st: Arc<Stalwart>, names: Vec<String>, mut rx: mpsc::UnboundedReceiver<Vec<u8>>) {
    tokio::spawn(async move {
        while let Some(pem) = rx.recv().await {
            let Some((key, chain)) = split_pem(&pem) else {
                tracing::warn!("certificate: unexpected format, not copied to Stalwart");
                continue;
            };
            for attempt in 1..=10u32 {
                match st.set_default_certificate(&names, &chain, &key).await {
                    Ok(true) => {
                        match st.reload_tls_certificates().await {
                            Ok(()) => tracing::info!("certificate copied to Stalwart (SMTP STARTTLS)"),
                            Err(e) => tracing::warn!(error = %e, "certificate copied to Stalwart, but it could not reload it: restart Stalwart"),
                        }
                        break;
                    }
                    Ok(false) => break,
                    Err(e) => {
                        tracing::warn!(error = %e, attempt, "certificate: could not copy it to Stalwart");
                        tokio::time::sleep(std::time::Duration::from_secs(30 * attempt as u64)).await;
                    }
                }
            }
        }
    });
}

/// `https://mta-sts.<domain>/.well-known/mta-sts.txt`: Stalwart's policy.
pub async fn mta_sts(State(s): State<crate::AppState>, headers: HeaderMap) -> Response {
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    let host = host.rsplit_once(':').map(|(h, _)| h).unwrap_or(host).to_lowercase();
    if !host.starts_with("mta-sts.") {
        return StatusCode::NOT_FOUND.into_response();
    }
    match s.st.mta_sts_policy(&host).await {
        Ok(policy) => ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], policy).into_response(),
        Err(e) => {
            tracing::warn!(error = %e, "MTA-STS: no policy from Stalwart");
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
    }
}

/// Serves `app` over HTTPS with a Let's Encrypt certificate.
pub async fn serve(cfg: TlsConfig, app: axum::Router, st: Arc<Stalwart>) -> anyhow::Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    std::fs::create_dir_all(&cfg.cache_dir)?;
    let names: Vec<String> = std::iter::once(cfg.domain.clone()).chain(cfg.extra_names.iter().cloned()).collect();
    let (tx, rx) = mpsc::unbounded_channel();
    share_with_stalwart(st, names.clone(), rx);
    let mut state = rustls_acme::AcmeConfig::new(names.clone())
        .contact(cfg.contact.iter().map(|e| format!("mailto:{e}")))
        .cache(SharingCache { dir: DirCache::new(cfg.cache_dir.clone()), tx })
        .directory_lets_encrypt(!cfg.staging)
        .state();
    let acceptor = state.axum_acceptor(state.default_rustls_config());
    let all_names = names.join(", ");
    let domain = all_names.clone();
    tokio::spawn(async move {
        while let Some(event) = state.next().await {
            match event {
                Ok(ok) => tracing::info!(domain = %domain, event = ?ok, "certificate"),
                Err(err) => tracing::warn!(domain = %domain, error = %err, "certificate: Let's Encrypt could not issue or renew it (is port 443 reachable from the internet and the DNS name pointing here?)"),
            }
        }
    });
    tracing::info!("PoPosta listening on https://{} ({}); certificate for {all_names}", cfg.domain, cfg.addr);
    axum_server::bind(cfg.addr)
        .acceptor(acceptor)
        .serve(app.into_make_service_with_connect_info::<SocketAddr>())
        .await?;
    Ok(())
}

/// On the plain HTTP listener: the health check and local tools stay, the
/// rest goes to the HTTPS address.
pub async fn redirect_to_https(public_url: axum::extract::State<String>, req: Request, next: Next) -> Response {
    // Local means the connection comes from this machine; the Host header
    // is whatever the client wrote.
    let local = req
        .extensions()
        .get::<axum::extract::ConnectInfo<SocketAddr>>()
        .is_some_and(|c| c.0.ip().to_canonical().is_loopback());
    if local || req.uri().path() == "/healthz" {
        return next.run(req).await;
    }
    let path = req.uri().path_and_query().map(|p| p.as_str()).unwrap_or("/");
    Redirect::permanent(&format!("{}{path}", public_url.0.trim_end_matches('/'))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ips(list: &[&str]) -> Vec<IpAddr> {
        list.iter().map(|ip| ip.parse().unwrap()).collect()
    }

    #[test]
    fn a_name_points_here_only_with_all_its_addresses() {
        let here = ips(&["192.0.2.10", "2001:db8::10"]);
        assert!(points_here(&ips(&["192.0.2.10"]), &here));
        assert!(points_here(&ips(&["2001:db8::10", "192.0.2.10"]), &here));
        // Another server, or one of two addresses elsewhere.
        assert!(!points_here(&ips(&["198.51.100.7"]), &here));
        assert!(!points_here(&ips(&["192.0.2.10", "198.51.100.7"]), &here));
        // No such name.
        assert!(!points_here(&[], &here));
    }
}

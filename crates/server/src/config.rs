use anyhow::Context;
use poposta_stalwart::{Config as StalwartConfig, Credentials};

pub struct Config {
    pub database_url: String,
    /// Public base URL of this app, e.g. http://poposta.netbird.local:3000
    pub public_url: String,
    pub oidc_issuer: String,
    pub oidc_client_id: String,
    pub oidc_client_secret: String,
    /// Email of the first mail-admin; gets is_admin on login.
    pub first_admin_email: String,
    pub stalwart: StalwartConfig,
    pub secure_cookies: bool,
    /// Optional "X-Sent-By" header on outgoing mail.
    pub sent_by_header: bool,
}

fn var(name: &str) -> anyhow::Result<String> {
    std::env::var(name).with_context(|| format!("missing environment variable {name}"))
}

fn var_or(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let public_url = var_or("POPOSTA_PUBLIC_URL", "http://localhost:3000");
        Ok(Config {
            database_url: var("DATABASE_URL")?,
            secure_cookies: public_url.starts_with("https://"),
            public_url,
            // Optional once the provider is configured in the admin UI.
            oidc_issuer: var_or("OIDC_ISSUER", ""),
            oidc_client_id: var_or("OIDC_CLIENT_ID", ""),
            oidc_client_secret: var_or("OIDC_CLIENT_SECRET", ""),
            first_admin_email: var_or("POPOSTA_FIRST_ADMIN", "").to_lowercase(),
            stalwart: StalwartConfig {
                base_url: var_or("STALWART_URL", "http://127.0.0.1:8080"),
                service: Credentials { user: var("STALWART_SERVICE_USER")?, secret: var("STALWART_SERVICE_SECRET")? },
                admin: Credentials { user: var("STALWART_ADMIN_USER")?, secret: var("STALWART_ADMIN_SECRET")? },
            },
            sent_by_header: var_or("POPOSTA_SENT_BY_HEADER", "true") == "true",
        })
    }
}

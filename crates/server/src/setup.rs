//! First-start helpers for the all-in-one container (deploy/docker/entrypoint.sh).
//! They need only the Stalwart settings, not the database.
//!
//!   poposta-server stalwart-bootstrap <file>   finish Stalwart's bootstrap mode and write
//!                                              STALWART_ADMIN_USER / STALWART_ADMIN_SECRET to <file>
//!   poposta-server stalwart-service-account    create the service account if it is missing

use anyhow::Context;
use poposta_stalwart::{BootstrapSettings, Config, Credentials, DataStore, PostgresStore, Stalwart};
use std::time::Duration;

fn var(name: &str) -> anyhow::Result<String> {
    std::env::var(name).map_err(|_| anyhow::anyhow!("missing environment variable {name}"))
}

fn stalwart_url() -> String {
    std::env::var("STALWART_URL").unwrap_or_else(|_| "http://127.0.0.1:8080".into())
}

/// Retries `f` once a second while Stalwart starts (or restarts).
async fn retry<T, F, Fut>(what: &str, f: F) -> anyhow::Result<T>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = poposta_stalwart::Result<T>>,
{
    let mut last = None;
    for _ in 0..90 {
        match f().await {
            Ok(v) => return Ok(v),
            Err(e) => last = Some(e),
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    Err(anyhow::anyhow!("{what}: {}", last.map(|e| e.to_string()).unwrap_or_default()))
}

pub async fn run(cmd: &str, args: &[String]) -> anyhow::Result<()> {
    match cmd {
        "stalwart-bootstrap" => {
            let out = args.first().ok_or_else(|| anyhow::anyhow!("usage: poposta-server stalwart-bootstrap <file>"))?;
            let (user, secret) = var("STALWART_RECOVERY_ADMIN")?
                .split_once(':')
                .map(|(u, p)| (u.to_string(), p.to_string()))
                .ok_or_else(|| anyhow::anyhow!("STALWART_RECOVERY_ADMIN must be user:password"))?;
            let recovery = Credentials { user, secret };
            let settings = BootstrapSettings {
                hostname: var("POPOSTA_MAIL_HOSTNAME")?,
                domain: var("POPOSTA_MAIL_DOMAIN")?,
                request_tls_certificate: std::env::var("STALWART_ACME").is_ok_and(|v| v == "true" || v == "1"),
                data_store: data_store()?,
            };
            let url = stalwart_url();
            let admin = retry("Stalwart bootstrap", || poposta_stalwart::bootstrap(&url, &recovery, &settings)).await?;
            write_private(out, &format!("STALWART_ADMIN_USER={}\nSTALWART_ADMIN_SECRET={}\n", admin.user, admin.secret))?;
            println!("Stalwart set up for {} ({}); administrator {}", settings.domain, settings.hostname, admin.user);
            Ok(())
        }
        "stalwart-service-account" => {
            let st = Stalwart::new(Config {
                base_url: stalwart_url(),
                service: Credentials { user: var("STALWART_SERVICE_USER")?, secret: var("STALWART_SERVICE_SECRET")? },
                admin: Credentials { user: var("STALWART_ADMIN_USER")?, secret: var("STALWART_ADMIN_SECRET")? },
            });
            if retry("Stalwart service account", || st.ensure_service_account()).await? {
                println!("created Stalwart service account {}", st.service_user());
            }
            Ok(())
        }
        // With built-in HTTPS, PoPosta needs Stalwart's default HTTPS port:
        // Stalwart's listener moves to 8443. Prints "restart" when Stalwart
        // has to be restarted to let go of the port.
        "stalwart-free-https-port" => {
            let public_url = std::env::var("POPOSTA_PUBLIC_URL").unwrap_or_default();
            let Some(tls) = crate::tls::TlsConfig::from_env(&public_url)? else { return Ok(()) };
            let st = Stalwart::new(Config {
                base_url: stalwart_url(),
                service: Credentials { user: String::new(), secret: String::new() },
                admin: Credentials { user: var("STALWART_ADMIN_USER")?, secret: var("STALWART_ADMIN_SECRET")? },
            });
            let port = tls.addr.port();
            let moved = retry("Stalwart listeners", || st.move_listeners(port, 8443)).await?;
            if !moved.is_empty() {
                eprintln!("moved Stalwart listener {} from port {port} to 8443 (PoPosta serves HTTPS there)", moved.join(", "));
                println!("restart");
            }
            Ok(())
        }
        other => anyhow::bail!("unknown command {other}"),
    }
}

/// STALWART_DATABASE_URL (postgres://user:password@host:port/database)
/// puts Stalwart's data in Postgres, STALWART_DATA_PATH in a RocksDB
/// directory; neither keeps Stalwart's default.
fn data_store() -> anyhow::Result<DataStore> {
    if let Some(url) = std::env::var("STALWART_DATABASE_URL").ok().filter(|u| !u.is_empty()) {
        let u = url::Url::parse(&url).context("STALWART_DATABASE_URL")?;
        let decode = |s: &str| percent_encoding::percent_decode_str(s).decode_utf8_lossy().into_owned();
        let database = u.path().trim_start_matches('/');
        anyhow::ensure!(u.scheme().starts_with("postgres") && !database.is_empty(), "STALWART_DATABASE_URL must be postgres://user:password@host:port/database");
        return Ok(DataStore::Postgres(PostgresStore {
            host: u.host_str().unwrap_or("127.0.0.1").to_string(),
            port: u.port().unwrap_or(5432),
            database: decode(database),
            user: decode(u.username()),
            password: decode(u.password().unwrap_or("")),
        }));
    }
    Ok(match std::env::var("STALWART_DATA_PATH").ok().filter(|p| !p.is_empty()) {
        Some(path) => DataStore::RocksDb(path),
        None => DataStore::Default,
    })
}

/// Writes a file only its owner can read.
fn write_private(path: &str, content: &str) -> anyhow::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    f.write_all(content.as_bytes())?;
    Ok(())
}

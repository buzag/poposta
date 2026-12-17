//! Commands for the people and AI agents who install and run PoPosta:
//!
//! * `poposta-server preflight [--hostname h] [--domain d]`: before installing,
//!   is this machine ready (ports, memory, disk, outgoing port 25, DNS)?
//!   Needs no database.
//! * `poposta-server doctor [--no-dns]`: is the running installation healthy?
//! * `poposta-server dns-records [--domain d]`: the DNS records to publish.
//! * `poposta-server audit`: a security review (admins, keys, secrets on
//!   disk, web access, backups, version).
//! * `poposta-server upgrade-check`: newer releases and what to read first.
//!
//! All take `--json`. They only read, never change anything, and never print a
//! password, key or token. Exit code: 0 when everything is fine (notes
//! allowed), 1 when something deserves attention, 2 when something is broken.
//!
//! Also here: the state directory where the server leaves the first admin key
//! and the setup link for the admin to read, instead of the log.

use crate::health;
use poposta_api_types::HealthStatus::{self, Fail, Note, Ok as Good, Warn};
use poposta_core::zone;
use poposta_stalwart::Stalwart;
use serde::Serialize;
use serde_json::json;
use sqlx::PgPool;
use std::net::{IpAddr, UdpSocket};
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

// ---------------------------------------------------------------------------
// Results
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct Item {
    section: String,
    id: String,
    status: HealthStatus,
    title: String,
    detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    domain: Option<String>,
    /// What to do about it, when the status is not ok.
    #[serde(skip_serializing_if = "Option::is_none")]
    fix: Option<String>,
}

fn item(section: &str, id: impl Into<String>, status: HealthStatus, title: impl Into<String>, detail: impl Into<String>) -> Item {
    Item { section: section.into(), id: id.into(), status, title: title.into(), detail: detail.into(), domain: None, fix: None }
}

impl Item {
    fn fix(mut self, f: impl Into<String>) -> Item {
        if self.status != Good {
            self.fix = Some(f.into());
        }
        self
    }
}

fn exit_code(items: &[Item]) -> i32 {
    match items.iter().map(|i| i.status).max() {
        Some(Fail) => 2,
        Some(Warn) => 1,
        _ => 0,
    }
}

/// Prints the results and ends the process with the exit code.
fn finish(command: &str, items: Vec<Item>, json_out: bool) -> ! {
    let code = exit_code(&items);
    let count = |s: HealthStatus| items.iter().filter(|i| i.status == s).count();
    let overall = items.iter().map(|i| i.status).max().unwrap_or(Good);
    if json_out {
        let out = json!({
            "command": command,
            "version": crate::version(),
            "status": overall,
            "summary": {"ok": count(Good), "note": count(Note), "warn": count(Warn), "fail": count(Fail)},
            "checks": items,
        });
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
    } else {
        println!("PoPosta {command} ({})\n", crate::version());
        let mut section = String::new();
        for i in &items {
            if i.section != section {
                section = i.section.clone();
                println!("{}", section_title(&section));
            }
            let mark = match i.status {
                Good => "  ok  ",
                Note => "  note",
                Warn => "  WARN",
                Fail => "  FAIL",
            };
            let dom = i.domain.as_deref().map(|d| format!("[{d}] ")).unwrap_or_default();
            println!("{mark}  {dom}{}: {}", i.title, i.detail);
            if let Some(f) = &i.fix {
                println!("        → {f}");
            }
        }
        println!(
            "\n{} ok, {} notes, {} warnings, {} problems",
            count(Good),
            count(Note),
            count(Warn),
            count(Fail)
        );
    }
    std::process::exit(code)
}

fn section_title(s: &str) -> &str {
    match s {
        "system" => "System",
        "network" => "Network",
        "dns" => "DNS",
        "database" => "Database",
        "server" => "Server",
        "blocklists" => "Blocklists",
        "access" => "Sign-in and access",
        "mail" => "Mail",
        "admins" => "Admins",
        "bots" => "Bots and API keys",
        "secrets" => "Secrets",
        "backup" => "Backups",
        "version" => "Version",
        "releases" => "Releases since this version",
        "upgrade" => "Upgrading",
        other => other,
    }
}

/// `--flag` present?
fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

/// `--name value`
fn value(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(|v| v.trim().trim_end_matches('.').to_lowercase())
}

fn check_args(args: &[String], flags: &[&str], values: &[&str], usage: &str) -> anyhow::Result<()> {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if flags.contains(&a.as_str()) {
            continue;
        }
        if values.contains(&a.as_str()) && it.next().is_some() {
            continue;
        }
        // Not 1 or 2: those mean warnings and problems.
        eprintln!("{usage}");
        std::process::exit(64);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Shared probes
// ---------------------------------------------------------------------------

/// Connects to an SMTP server and reads its greeting ("220 …").
async fn smtp_greeting(addr: &str) -> Result<String, String> {
    let fut = async {
        let mut s = tokio::net::TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
        let mut buf = [0u8; 512];
        let n = s.read(&mut buf).await.map_err(|e| e.to_string())?;
        let _ = s.write_all(b"QUIT\r\n").await;
        let line = String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or("").to_string();
        if line.starts_with("220") {
            Ok(line)
        } else {
            Err(format!("unexpected answer: {line}"))
        }
    };
    match tokio::time::timeout(Duration::from_secs(10), fut).await {
        Ok(r) => r,
        Err(_) => Err("no answer within 10 seconds".into()),
    }
}

async fn outbound_25() -> Item {
    match smtp_greeting("gmail-smtp-in.l.google.com:25").await {
        Ok(_) => item("network", "outbound-25", Good, "Outgoing port 25", "other mail servers can be reached"),
        Err(e) => item("network", "outbound-25", Fail, "Outgoing port 25", format!("blocked or unreachable ({e})"))
            .fix("Mail can't be delivered to other servers. Many hosting providers block port 25 on new servers: ask yours to unblock it."),
    }
}

/// The address this machine uses to reach the internet (no packet is sent).
fn local_addr(v6: bool) -> Option<IpAddr> {
    let (bind, target) = if v6 { ("[::]:0", "[2606:4700:4700::1111]:53") } else { ("0.0.0.0:0", "1.1.1.1:53") };
    let s = UdpSocket::bind(bind).ok()?;
    s.connect(target).ok()?;
    s.local_addr().ok().map(|a| a.ip())
}

fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_private() || v4.is_loopback() || v4.is_link_local() || v4.is_unspecified() || (o[0] == 100 && (o[1] & 0xc0) == 64))
        }
        IpAddr::V6(v6) => {
            let s = v6.segments()[0];
            !(v6.is_loopback() || v6.is_unspecified() || (s & 0xfe00) == 0xfc00 || (s & 0xffc0) == 0xfe80)
        }
    }
}

async fn lookup(name: &str, v6: bool) -> Vec<IpAddr> {
    health::public_addresses(name).await.into_iter().filter(|ip| ip.is_ipv6() == v6).collect()
}

async fn reverse(ip: IpAddr) -> Vec<String> {
    let Some(r) = health::resolver() else { return vec![] };
    crate::dns::ptr(r, ip).await
}

async fn mx(domain: &str) -> Result<Vec<String>, String> {
    let r = health::resolver().ok_or("no DNS resolver")?;
    crate::dns::mx(r, domain).await
}

fn gb(bytes: i64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}

// ---------------------------------------------------------------------------
// preflight
// ---------------------------------------------------------------------------

const PREFLIGHT_USAGE: &str = "usage: poposta-server preflight [--hostname <mail.example.com>] [--domain <example.com>] [--json]";

/// `poposta-server preflight`: is this machine ready for PoPosta? Run it in
/// the image with the host's network, before the first start:
/// `docker run --rm --network host ghcr.io/buzag/poposta preflight --hostname mail.example.com`
pub async fn preflight(args: &[String]) -> anyhow::Result<()> {
    check_args(args, &["--json"], &["--hostname", "--domain"], PREFLIGHT_USAGE)?;
    let hostname = value(args, "--hostname");
    let domain = value(args, "--domain").or_else(|| hostname.as_deref().and_then(|h| h.split_once('.')).filter(|(_, d)| d.contains('.')).map(|(_, d)| d.to_string()));
    let mut items = Vec::new();

    // System
    let os = std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|t| t.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=").map(|v| v.trim_matches('"').to_string())))
        .unwrap_or_else(|| std::env::consts::OS.to_string());
    let container = std::path::Path::new("/.dockerenv").exists();
    items.push(item(
        "system",
        "platform",
        Good,
        "Platform",
        format!("{} {}{}", std::env::consts::ARCH, os, if container { " (inside a container: memory and disk are the host's)" } else { "" }),
    ));
    if let Some((total, avail)) = meminfo() {
        // A "1 GB" server reports a little less than 1e9 bytes.
        let status = if total < 700_000_000 {
            Fail
        } else if total < 1_400_000_000 {
            Note
        } else {
            Good
        };
        items.push(
            item("system", "memory", status, "Memory", format!("{} total, {} available", gb(total), gb(avail)))
                .fix("About 1 GB is enough to start (a small team uses about 300 MB); add swap or memory as the team and the mail grow."),
        );
    }
    for d in health::disks() {
        let status = if d.avail < 2_000_000_000 {
            Fail
        } else if d.avail < 10_000_000_000 {
            Warn
        } else {
            Good
        };
        items.push(
            item("system", format!("disk:{}", d.path), status, format!("Disk space ({})", d.path), format!("{} free of {}", gb(d.avail), gb(d.total())))
                .fix("Mail, attachments and backups need room to grow: at least 10 GB free is a good start."),
        );
    }

    // Ports
    for (port, need, what) in [(25u16, Fail, "receiving mail"), (443, Fail, "the web app and its certificate"), (80, Note, "redirecting http:// to https:// (optional)")] {
        items.push(port_check(port, need, what));
    }
    items.push(outbound_25().await);

    // Addresses
    let v4 = local_addr(false);
    let v6 = local_addr(true).filter(|ip| is_public(*ip));
    match v4 {
        Some(ip) if is_public(ip) => items.push(item("network", "ipv4", Good, "IPv4 address", ip.to_string())),
        Some(ip) => items.push(
            item("network", "ipv4", Note, "IPv4 address", format!("{ip} is a private address: this machine is behind NAT or a firewall"))
                .fix("Forward TCP ports 25 and 443 from the public address to this machine, and point DNS at the public address."),
        ),
        None => items.push(item("network", "ipv4", Warn, "IPv4 address", "no IPv4 route to the internet").fix("Mail servers need IPv4: most of the internet's mail still uses it.")),
    }
    items.push(match v6 {
        Some(ip) => item("network", "ipv6", Good, "IPv6 address", ip.to_string()),
        None => item("network", "ipv6", Note, "IPv6 address", "none (fine: IPv4 is enough)"),
    });

    // DNS for the hostname
    if let Some(h) = &hostname {
        let a = lookup(h, false).await;
        let aaaa = lookup(h, true).await;
        let here4 = v4.filter(|ip| is_public(*ip));
        items.push(match (a.is_empty(), here4) {
            (true, Some(ip)) => item("dns", "a", Warn, format!("A record of {h}"), "missing").fix(format!("Create an A record: {h} → {ip}")),
            (true, None) => item("dns", "a", Warn, format!("A record of {h}"), "missing").fix(format!("Create an A record for {h} pointing at this server's public IPv4 address")),
            (false, Some(ip)) if a.contains(&ip) => item("dns", "a", Good, format!("A record of {h}"), format!("{ip}, this server")),
            (false, Some(ip)) => item("dns", "a", Fail, format!("A record of {h}"), format!("{}, but this server is {ip}", join(&a)))
                .fix(format!("Point {h} at {ip}, unless the address in DNS forwards to this machine")),
            (false, None) => item("dns", "a", Note, format!("A record of {h}"), format!("{} (can't compare from behind NAT)", join(&a)))
                .fix("Make sure that address forwards ports 25 and 443 to this machine."),
        });
        if !aaaa.is_empty() {
            items.push(match v6 {
                Some(ip) if aaaa.contains(&ip) => item("dns", "aaaa", Good, format!("AAAA record of {h}"), format!("{ip}, this server")),
                Some(ip) => item("dns", "aaaa", Warn, format!("AAAA record of {h}"), format!("{}, but this server's IPv6 address is {ip}", join(&aaaa)))
                    .fix(format!("Fix or remove the AAAA record of {h}: visitors and mail servers that try IPv6 first would miss this server")),
                None => item("dns", "aaaa", Warn, format!("AAAA record of {h}"), format!("{}, but this server has no IPv6 address", join(&aaaa)))
                    .fix(format!("Remove the AAAA record of {h}: visitors and mail servers that try IPv6 first would miss this server")),
            });
        }
        if let Some(ip) = here4 {
            let names = reverse(ip).await;
            items.push(if names.iter().any(|n| n == h) {
                item("dns", "ptr", Good, format!("Reverse DNS (PTR) of {ip}"), h.clone())
            } else {
                item("dns", "ptr", Warn, format!("Reverse DNS (PTR) of {ip}"), if names.is_empty() { "none".to_string() } else { names.join(", ") })
                    .fix(format!("Ask your hosting provider (usually a field in its control panel) to set the reverse DNS of {ip} to {h}: many mail servers reject mail without it"))
            });
        }
    }

    // Existing mail for the domain
    if let Some(d) = &domain {
        items.push(match mx(d).await {
            Ok(list) if list.is_empty() => item("dns", "mx", Good, format!("Mail for {d}"), "no MX record yet: nothing receives mail for this domain today"),
            Ok(list) if hostname.as_ref().is_some_and(|h| list.contains(h)) => item("dns", "mx", Good, format!("Mail for {d}"), format!("already pointed at {}", list.join(", "))),
            Ok(list) => item("dns", "mx", Warn, format!("Mail for {d}"), format!("received today by {}", list.join(", ")))
                .fix(format!("Changing the MX record moves all mail for {d} to PoPosta and the current mailboxes stop receiving: plan the move (or use another domain or a subdomain to try PoPosta first)")),
            Err(e) => item("dns", "mx", Note, format!("Mail for {d}"), format!("could not look up the MX record: {e}")),
        });
    }

    finish("preflight", items, flag(args, "--json"))
}

fn join(ips: &[IpAddr]) -> String {
    ips.iter().map(IpAddr::to_string).collect::<Vec<_>>().join(", ")
}

/// (total, available) bytes from /proc/meminfo.
fn meminfo() -> Option<(i64, i64)> {
    let t = std::fs::read_to_string("/proc/meminfo").ok()?;
    let kb = |key: &str| t.lines().find_map(|l| l.strip_prefix(key)).and_then(|v| v.split_whitespace().next()).and_then(|v| v.parse::<i64>().ok()).map(|v| v * 1024);
    Some((kb("MemTotal:")?, kb("MemAvailable:").unwrap_or(0)))
}

fn port_check(port: u16, need: HealthStatus, what: &str) -> Item {
    let title = format!("Port {port}");
    match std::net::TcpListener::bind(("0.0.0.0", port)) {
        Ok(_) => item("network", format!("port-{port}"), Good, title, format!("free, for {what}")),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            let hint = match port {
                25 => "Another mail server (Postfix, Exim, Sendmail…) is probably running: PoPosta needs port 25 for itself. Find it with `ss -ltnp 'sport = :25'`.",
                443 => "A web server or reverse proxy is using it. Either stop it, or keep it in front of PoPosta (see https://poposta.com/configure.md, \"Behind a reverse proxy\").",
                _ => "Something else serves plain HTTP here; PoPosta works without port 80.",
            };
            item("network", format!("port-{port}"), need, title, format!("in use, needed for {what}"))
                .fix(format!("{hint} (If PoPosta already runs here, it is PoPosta itself: preflight is meant for before the installation.)"))
        }
        Err(e) => item("network", format!("port-{port}"), Note, title, format!("could not test ({e})")).fix("Run preflight as root, or in the PoPosta image with --network host."),
    }
}

// ---------------------------------------------------------------------------
// doctor
// ---------------------------------------------------------------------------

const DOCTOR_USAGE: &str = "usage: poposta-server doctor [--no-dns] [--json]";

/// `poposta-server doctor`: the health of this installation, checked now.
pub async fn doctor(db: &PgPool, cfg: &crate::config::Config, args: &[String]) -> anyhow::Result<()> {
    check_args(args, &["--json", "--no-dns"], &[], DOCTOR_USAGE)?;
    let mut items = Vec::new();

    // Database and migrations (read only: the server applies them when it starts).
    let migrator = sqlx::migrate!("./migrations");
    let applied: Vec<i64> = sqlx::query_scalar("SELECT version FROM _sqlx_migrations WHERE success").fetch_all(db).await.unwrap_or_default();
    let known: Vec<i64> = migrator.iter().map(|m| m.version).collect();
    let pending = known.iter().filter(|v| !applied.contains(v)).count();
    let newer: Vec<&i64> = applied.iter().filter(|v| !known.contains(v)).collect();
    items.push(if !newer.is_empty() {
        item("database", "migrations", Fail, "Database", format!("changed by a newer PoPosta (migration {}): this version can't run on it", newer.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(", ")))
            .fix("Run the newer PoPosta version again, or restore the backup taken before the upgrade (see https://poposta.com/upgrade.md)")
    } else if pending > 0 {
        item("database", "migrations", Note, "Database", format!("connected; {pending} update(s) will be applied when the server starts"))
    } else {
        item("database", "migrations", Good, "Database", format!("connected, up to date ({} migrations)", applied.len()))
    });

    // Server, DNS and blocklists: the same checks as Admin → Server health.
    let st = Stalwart::new(cfg.stalwart.clone());
    for f in health::fresh(db, &st, &cfg.stalwart.base_url, !flag(args, "--no-dns")).await {
        let fix = fix_for(f.section, &f.id, f.status);
        items.push(Item { section: f.section.into(), id: f.id, status: f.status, title: f.title, detail: f.detail, domain: f.domain, fix });
    }

    // Mail ports
    let smtp_host = url::Url::parse(&cfg.stalwart.base_url).ok().and_then(|u| u.host_str().map(String::from)).unwrap_or_else(|| "127.0.0.1".into());
    items.push(match smtp_greeting(&format!("{smtp_host}:25")).await {
        Ok(g) => item("mail", "smtp-in", Good, "Incoming mail (port 25)", g.chars().take(80).collect::<String>()),
        Err(e) => item("mail", "smtp-in", Fail, "Incoming mail (port 25)", format!("the mail server does not answer on {smtp_host}:25: {e}"))
            .fix("Check that the mail engine runs (`docker logs` of the PoPosta container) and that nothing else holds port 25."),
    });
    let mut out25 = outbound_25().await;
    out25.section = "mail".into();
    items.push(out25);

    // Sign-in
    items.push(extra_ca_item());
    match crate::auth::startup_settings(cfg, db).await {
        Ok((Some(set), source)) => items.push(match crate::auth::Oidc::discover(set.clone(), &cfg.public_url, 1).await {
            Ok(_) => item("access", "sign-in", Good, "Sign-in provider", format!("{} answers (settings from the {source})", set.issuer)),
            Err(e) => item("access", "sign-in", Fail, "Sign-in provider", format!("{} does not answer: {e}", set.issuer))
                .fix("Nobody can sign in. Check the provider, or get in with `poposta-server sign-in-link` and fix it in Admin → System settings."),
        }),
        Ok((None, _)) => items.push(
            item("access", "sign-in", Warn, "Sign-in provider", "not set up yet: the server is in setup mode")
                .fix(format!("Open the setup link ({}) and set up the sign-in provider in Admin → System settings.", where_is(SETUP_LINK_FILE, "the server log"))),
        ),
        Err(e) => items.push(item("access", "sign-in", Fail, "Sign-in provider", e.to_string())),
    }
    items.push(match crate::firstadmin::any_admin(db).await {
        Ok(true) => item("access", "admin", Good, "Admin", "at least one person is an admin"),
        Ok(false) => item("access", "admin", Note, "Admin", "nobody has signed in yet: the first person who signs in with the sign-in provider becomes the admin"),
        Err(e) => item("access", "admin", Warn, "Admin", format!("could not check: {e}")),
    });

    web_access_items(&mut items);

    // HTTPS, as seen from this server.
    if cfg.public_url.starts_with("https://") {
        let url = format!("{}/healthz", cfg.public_url.trim_end_matches('/'));
        let client = reqwest::Client::builder().timeout(Duration::from_secs(10)).build()?;
        items.push(match client.get(&url).send().await {
            Ok(r) if r.status().is_success() => item("access", "https", Good, "HTTPS", format!("{} answers with a valid certificate (checked from this server)", cfg.public_url)),
            Ok(r) => item("access", "https", Warn, "HTTPS", format!("{url} answered {}", r.status())),
            Err(e) => item("access", "https", Fail, "HTTPS", format!("{}: {}", cfg.public_url, error_chain(&e)))
                .fix("Let's Encrypt needs the DNS name to point here and port 443 to be reachable from the internet; see the certificate lines in the server log."),
        });
    } else {
        items.push(
            item("access", "https", Note, "HTTPS", format!("the public URL is {}", cfg.public_url))
                .fix("Fine for a test. For real use set POPOSTA_PUBLIC_URL to https://<mail hostname>: browsers need HTTPS for notifications and the installable app."),
        );
    }

    finish("doctor", items, flag(args, "--json"))
}

/// The private certificate authority for backups and sign-in. Loads it, so
/// the sign-in check after this trusts it like the server does.
fn extra_ca_item() -> Item {
    let check = |status, detail: String| item("access", "extra-ca", status, "Extra certificate authority", detail);
    if let Err(e) = crate::extraca::init() {
        return check(Fail, format!("{e:#}")).fix("The server won't start again like this. Mount a PEM file with the CA's root certificate there, or remove the setting (see https://poposta.com/configure.md)");
    }
    let Some(ca) = crate::extraca::loaded() else {
        return check(Good, "none: only public ones are trusted".into());
    };
    let left = (ca.expires - chrono::Utc::now()).num_days();
    let until = ca.expires.date_naive();
    let what = format!("{} certificate(s) from {}", ca.count(), ca.path);
    // Only a warning even when expired: TLS doesn't check a root's own dates,
    // but the CA is about to be replaced (or was) and then this file is too old.
    let status = if left < 30 { Warn } else { Good };
    let when = if ca.expires <= chrono::Utc::now() { "expired on" } else { "the first one expires on" };
    check(status, format!("{what}; {when} {until} ({})", ca.expires_name))
        .fix(format!("Add the CA's new root certificate to {} and restart PoPosta, before servers get certificates from it", ca.path))
}

/// Who can reach the web app, API and MCP (doctor and audit).
fn web_access_items(items: &mut Vec<Item>) {
    match crate::webaccess::WebAccess::from_env() {
        Ok(wa) => {
            items.push(item("access", "web-access", if wa.is_private() { Good } else { Note }, "Web app", wa.describe()));
            if let Some((gw, net)) = wa.risky_gateway() {
                items.push(
                    item("access", "web-access-gateway", Fail, "Private web mode", format!("{net} contains the container's gateway {gw}: connections through Docker's port proxy come from there, so the internet may get in"))
                        .fix("Give POPOSTA_WEB_ALLOW your LAN's exact range instead (for example 192.168.1.0/24), one that doesn't contain the gateway"),
                );
            }
            if let Some(gw) = wa.gateway_trusted() {
                items.push(
                    item("access", "trusted-proxy-gateway", Warn, "Trusted proxies", format!("POPOSTA_TRUSTED_PROXIES includes the container's gateway {gw}: every connection Docker's port proxy forwards looks like that proxy, and its X-Forwarded-For is believed"))
                        .fix("Publish the web port for the proxy's host only (-p 127.0.0.1:3000:3000), or run the proxy in the same Docker network and list its own address"),
                );
            }
        }
        Err(e) => items.push(item("access", "web-access", Fail, "Web app", e.to_string())),
    }
}

/// Advice for the stored health checks, by id.
fn fix_for(section: &str, id: &str, status: HealthStatus) -> Option<String> {
    if status == Good {
        return None;
    }
    if section == "blocklists" {
        return Some("The server's address or the domain is on a blocklist: the list's website explains why and how to get removed.".into());
    }
    let base = id.split(':').next().unwrap_or(id);
    let f = match base {
        "stalwart" => "The mail engine does not answer: check the PoPosta container's log.",
        "disk" => "Free up space or grow the disk; old backups and Docker images are common culprits.",
        "queue" => "Outgoing mail is stuck: check outgoing port 25, and the reverse DNS and SPF of the mail hostname.",
        "backup" => "Set up automatic backups in Admin → Backup (see https://poposta.com/backup.md).",
        "ptr" => "Ask your hosting provider to set the reverse DNS of the server's address to the mail hostname.",
        _ if section == "dns" => "Publish the records from `poposta-server dns-records` at your DNS provider (changes can take up to an hour to show).",
        _ => return None,
    };
    Some(f.to_string())
}

pub fn error_chain(e: &dyn std::error::Error) -> String {
    let mut s = e.to_string();
    let mut cur = e.source();
    while let Some(c) = cur {
        s.push_str(": ");
        s.push_str(&c.to_string());
        cur = c.source();
    }
    s
}

// ---------------------------------------------------------------------------
// dns-records
// ---------------------------------------------------------------------------

const DNS_USAGE: &str = "usage: poposta-server dns-records [--domain <example.com>] [--json]";

/// `poposta-server dns-records`: the records each mail domain needs, from the
/// mail engine (it holds the DKIM keys).
pub async fn dns_records(cfg: &crate::config::Config, args: &[String]) -> anyhow::Result<()> {
    check_args(args, &["--json"], &["--domain"], DNS_USAGE)?;
    let only = value(args, "--domain");
    let st = Stalwart::new(cfg.stalwart.clone());
    let domains = st.domain_details().await.map_err(|e| anyhow::anyhow!("could not read the domains from the mail server: {e}"))?;
    let domains: Vec<_> = domains.into_iter().filter(|d| only.as_ref().is_none_or(|o| d.name.eq_ignore_ascii_case(o))).collect();
    if domains.is_empty() {
        anyhow::bail!("no such domain{}", only.map(|o| format!(": {o}")).unwrap_or_default());
    }
    let web_host = url::Url::parse(&cfg.public_url).ok().and_then(|u| u.host_str().map(String::from)).unwrap_or_default();
    // Usually the same name; the reverse DNS has to match the mail server's.
    let host = st.hostname().await.unwrap_or_else(|_| web_host.clone());
    let split = !web_host.is_empty() && !web_host.eq_ignore_ascii_case(&host);
    let ip4 = local_addr(false).filter(|ip| is_public(*ip)).map(|ip| ip.to_string());

    let mut out = Vec::new();
    for d in &domains {
        let dom = d.name.to_lowercase();
        let mut records: Vec<serde_json::Value> = Vec::new();
        for (name, rtype, value) in zone::parse(&d.dns_zone) {
            let required = zone::required(&dom, &name, &rtype, &value);
            records.push(json!({"name": name, "type": rtype, "value": value, "required": required}));
        }
        out.push(json!({"domain": dom, "enabled": d.enabled, "records": records}));
    }
    let address = ip4.clone().unwrap_or_else(|| "<this server's public IPv4 address>".into());
    let host_record = json!({
        "name": host,
        "type": "A",
        "value": address,
        "required": true,
        "note": format!("the mail {}hostname; also set the reverse DNS (PTR) of that address to this name at the hosting provider", if split { "" } else { "and web " }),
    });

    if flag(args, "--json") {
        let mut all = json!({"hostname": host_record, "domains": out});
        if split {
            all["web_hostname"] = json!({"name": web_host, "type": "A", "value": address, "required": true, "note": "the address people open (POPOSTA_PUBLIC_URL)"});
        }
        println!("{}", serde_json::to_string_pretty(&all)?);
        return Ok(());
    }
    // A zone file that DNS providers can import as it is (TTLs, long TXT
    // values split into 255-character strings), the same as the admin page's
    // "Download zone file".
    println!("; DNS records for PoPosta, as a zone file (BIND format) to import at your DNS");
    println!("; provider. Required first; the optional ones add MTA-STS, TLS reports and mail");
    println!("; client auto-configuration. Don't remove unrelated records.\n");
    println!("; The server's name (and, at the hosting provider, its reverse DNS / PTR):");
    // Without a known address the line is a comment: it can't be imported.
    let comment = if ip4.is_some() { "" } else { "; " };
    println!("{comment}{}", zone::line(&host, "A", &address));
    if split {
        println!("; The address people open:");
        println!("{comment}{}", zone::line(&web_host, "A", &address));
    }
    for d in domains.iter().filter(|d| !d.dns_zone.trim().is_empty()) {
        println!("\n{}", zone::file(&d.name, &d.dns_zone).trim_end());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// audit
// ---------------------------------------------------------------------------

const AUDIT_USAGE: &str = "usage: poposta-server audit [--json]";

/// `poposta-server audit`: a security review of the installation: who has
/// admin rights, which keys could do the most harm, secrets left on disk,
/// who can reach the web app, backups and whether the version still gets
/// security fixes. Names admins and bots, never keys.
pub async fn audit(db: &PgPool, args: &[String]) -> anyhow::Result<()> {
    check_args(args, &["--json"], &[], AUDIT_USAGE)?;
    let now = chrono::Utc::now();
    let days = |t: chrono::DateTime<chrono::Utc>| (now - t).num_days();
    let mut items = Vec::new();

    // People with admin rights. Each one can read every mailbox and make keys.
    let admins: Vec<(String, Option<chrono::DateTime<chrono::Utc>>)> =
        sqlx::query_as(&format!("SELECT email, last_login FROM users WHERE {} ORDER BY email", crate::firstadmin::REAL_ADMIN)).fetch_all(db).await?;
    let names: Vec<&str> = admins.iter().map(|(e, _)| e.as_str()).collect();
    items.push(match admins.len() {
        0 => item("admins", "admins", Note, "Admins", "nobody yet: the first person who signs in becomes the admin"),
        n @ 1..=3 => item("admins", "admins", Good, "Admins", format!("{n}: {}", names.join(", "))),
        n => item("admins", "admins", Note, "Admins", format!("{n}: {}", names.join(", ")))
            .fix("Every admin can read every mailbox and create keys: keep admin rights to the people who need them (Admin → Users)."),
    });
    // The setup admin is not a person, but it is an admin: after a recovery
    // link (`sign-in-link` without --email) it can be signed in or own keys.
    let (setup_sessions, setup_keys): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM sessions s WHERE s.user_id = u.id AND s.expires_at > now()),
                (SELECT count(*) FROM bots b WHERE b.created_by = u.id)
         FROM users u WHERE u.oidc_issuer = 'poposta:setup' AND u.oidc_subject = 'setup' AND u.is_admin",
    )
    .fetch_optional(db)
    .await?
    .unwrap_or((0, 0));
    if !admins.is_empty() && (setup_sessions > 0 || setup_keys > 0) {
        items.push(
            item("admins", "setup-admin", Warn, "Setup admin", format!("still an admin next to the people above: {setup_sessions} open browser session(s), {setup_keys} key(s) made by it"))
                .fix("It is for the time before the first admin and for recovery. Sign its sessions out and move or delete its keys (Admin → Users, Admin → Bots and API keys)."),
        );
    }
    for (email, last) in &admins {
        let idle = last.map(days);
        if idle.is_none_or(|d| d > 90) {
            let when = idle.map(|d| format!("last signed in {d} days ago")).unwrap_or_else(|| "never signed in".into());
            items.push(item("admins", format!("admin-idle:{email}"), Warn, email.clone(), format!("admin, {when}")).fix("Remove admin rights nobody uses (Admin → Users)."));
        }
    }

    // Bots and API keys.
    let bots: Vec<(String, Option<String>, Option<chrono::DateTime<chrono::Utc>>, Option<chrono::DateTime<chrono::Utc>>, chrono::DateTime<chrono::Utc>, Vec<String>, Option<String>)> = sqlx::query_as(
        "SELECT u.name, b.key_prefix, b.expires_at, b.last_used_at, b.created_at, b.admin_scopes, b.all_mailboxes_role
         FROM bots b JOIN users u ON u.id = b.id ORDER BY u.name",
    )
    .fetch_all(db)
    .await?;
    if bots.is_empty() {
        items.push(item("bots", "bots", Good, "Bots", "none"));
    }
    for (name, prefix, expires, used, created, scopes, all_role) in bots {
        let id = format!("bot:{name}");
        let key = prefix.map(|p| format!("key {p}…")).unwrap_or_else(|| "no key".into());
        let rights = if scopes.iter().any(|s| s == "admin") {
            "full admin".to_string()
        } else if !scopes.is_empty() {
            format!("admin: {}", scopes.join(", "))
        } else if let Some(r) = all_role {
            format!("{r} in every mailbox")
        } else {
            "chosen mailboxes".to_string()
        };
        let expiry = match expires {
            Some(t) if t <= now => "expired".to_string(),
            Some(t) => format!("expires {}", t.format("%Y-%m-%d")),
            None => "never expires".to_string(),
        };
        let idle = used.map(days);
        let usage = idle.map(|d| if d == 0 { "used today".to_string() } else { format!("last used {d} days ago") }).unwrap_or_else(|| "never used".into());
        let detail = format!("{rights}, {key}, {expiry}, {usage}");
        let it = if expires.is_some_and(|t| t <= now) {
            item("bots", id, Note, name, detail).fix("Delete expired bots (Admin → Bots and API keys).")
        } else if rights == "full admin" && expires.is_none() {
            item("bots", id, Warn, name, detail)
                .fix("A full admin key that never expires is the most valuable thing to steal: give the bot an expiry, or only the admin permissions it needs (Admin → Bots and API keys).")
        } else if idle.map_or(days(created) > 30, |d| d > 90) {
            item("bots", id, Note, name, detail).fix("Delete bots nobody uses (Admin → Bots and API keys).")
        } else {
            item("bots", id, Good, name, detail)
        };
        items.push(it);
    }

    // Secrets and leftovers.
    let first_key = state_dir().map(|d| d.join(FIRST_KEY_FILE)).filter(|p| p.exists());
    items.push(match first_key {
        Some(p) => item("secrets", "first-admin-key", Warn, "First admin key file", format!("{} still exists", p.display()))
            .fix("Store the key in a password manager (the admin reads it themselves), then delete the file."),
        None => item("secrets", "first-admin-key", Good, "First admin key file", "not on disk"),
    });
    let setup_link = state_dir().map(|d| d.join(SETUP_LINK_FILE)).filter(|p| p.exists());
    if let Some(p) = setup_link {
        items.push(
            item("secrets", "setup-link", Warn, "Setup link file", format!("{} exists: whoever has the link is admin until someone signs in", p.display()))
                .fix("Finish the setup (the first sign-in ends it), or restart the server to replace the link."),
        );
    }
    let links: i64 = sqlx::query_scalar("SELECT count(*) FROM login_links WHERE expires_at > now()").fetch_one(db).await.unwrap_or(0);
    if links > 0 {
        items.push(item("secrets", "sign-in-links", Note, "Sign-in links", format!("{links} not used yet; each expires within 15 minutes")));
    }
    let failed: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = 'auth.login_failed' AND at > now() - interval '7 days'")
        .fetch_one(db)
        .await
        .unwrap_or(0);
    items.push(match failed {
        0 => item("access", "failed-sign-ins", Good, "Failed sign-ins", "none in the last 7 days"),
        n @ 1..=20 => item("access", "failed-sign-ins", Note, "Failed sign-ins", format!("{n} in the last 7 days")),
        n => item("access", "failed-sign-ins", Warn, "Failed sign-ins", format!("{n} in the last 7 days"))
            .fix("Look at them in Admin → Audit log; private web mode keeps strangers away from the sign-in page."),
    });
    web_access_items(&mut items);

    // Backups.
    let enabled: bool = sqlx::query_scalar("SELECT enabled FROM backup_settings").fetch_optional(db).await.ok().flatten().unwrap_or(false);
    let last_ok: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT max(finished_at) FROM backup_runs WHERE status = 'ok'").fetch_one(db).await.ok().flatten();
    items.push(match (enabled, last_ok) {
        (false, _) => item("backup", "backup", Warn, "Automatic backups", "off").fix("Set up S3 backups in Admin → Backup (https://poposta.com/backup.md)."),
        (true, None) => item("backup", "backup", Warn, "Automatic backups", "on, but none has finished yet").fix("Run one in Admin → Backup → Back up now, and check it finishes."),
        (true, Some(t)) if days(t) > 2 => item("backup", "backup", Warn, "Automatic backups", format!("last successful one {} days ago", days(t)))
            .fix("Admin → Backup shows why the recent ones failed."),
        (true, Some(t)) => item("backup", "backup", Good, "Automatic backups", format!("on, last one {}", t.format("%Y-%m-%d %H:%M UTC"))),
    });

    // Version: security fixes only go to the newest minor release.
    items.push(match releases().await {
        Ok(list) => version_item(&list),
        Err(e) => item("version", "version", Note, "Version", format!("{}; could not check for newer releases: {e}", env!("CARGO_PKG_VERSION"))),
    });

    finish("audit", items, flag(args, "--json"))
}

// ---------------------------------------------------------------------------
// upgrade-check
// ---------------------------------------------------------------------------

const UPGRADE_USAGE: &str = "usage: poposta-server upgrade-check [--json]";
const RELEASES_API: &str = "https://api.github.com/repos/buzag/poposta/releases?per_page=30";

struct Release {
    version: (u64, u64, u64),
    tag: String,
    url: String,
    date: String,
}

fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let mut p = s.trim().trim_start_matches('v').split(['.', '-', '+']).map(|x| x.parse::<u64>().ok());
    Some((p.next()??, p.next()??, p.next()??))
}

/// Published releases from GitHub, newest first (no drafts or pre-releases).
async fn releases() -> Result<Vec<Release>, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent(format!("poposta-server/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| e.to_string())?;
    let r = client.get(RELEASES_API).send().await.map_err(|e| error_chain(&e))?;
    if !r.status().is_success() {
        return Err(format!("GitHub answered {}", r.status()));
    }
    let list: Vec<serde_json::Value> = r.json().await.map_err(|e| e.to_string())?;
    let mut out: Vec<Release> = list
        .iter()
        .filter(|r| !r["draft"].as_bool().unwrap_or(false) && !r["prerelease"].as_bool().unwrap_or(false))
        .filter_map(|r| {
            let tag = r["tag_name"].as_str()?.to_string();
            Some(Release {
                version: parse_version(&tag)?,
                url: r["html_url"].as_str().unwrap_or_default().to_string(),
                date: r["published_at"].as_str().unwrap_or_default().chars().take(10).collect(),
                tag,
            })
        })
        .collect();
    out.sort_by(|a, b| b.version.cmp(&a.version));
    Ok(out)
}

fn version_item(list: &[Release]) -> Item {
    let here = env!("CARGO_PKG_VERSION");
    let mine = parse_version(here).unwrap_or_default();
    match list.first() {
        Some(latest) if latest.version > mine => {
            let minor = (latest.version.0, latest.version.1) != (mine.0, mine.1);
            item("version", "version", if minor { Warn } else { Note }, "Version", format!("{here}; {} is out ({})", latest.tag.trim_start_matches('v'), latest.date))
                .fix(if minor { "Security fixes only go to the newest minor version: plan the upgrade (`poposta-server upgrade-check`, https://poposta.com/upgrade.md)." } else { "A patch release only fixes things: upgrade soon (https://poposta.com/upgrade.md)." })
        }
        Some(_) => item("version", "version", Good, "Version", format!("{here}, the newest release")),
        None => item("version", "version", Note, "Version", format!("{here}; no releases found")),
    }
}

/// `poposta-server upgrade-check`: is there a newer release, which release
/// notes to read first, and how to upgrade. Asks GitHub; changes nothing.
pub async fn upgrade_check(args: &[String]) -> anyhow::Result<()> {
    check_args(args, &["--json"], &[], UPGRADE_USAGE)?;
    let mine = parse_version(env!("CARGO_PKG_VERSION")).unwrap_or_default();
    let mut items = Vec::new();
    match releases().await {
        Err(e) => items.push(item("version", "version", Warn, "Version", format!("{}; could not ask GitHub: {e}", env!("CARGO_PKG_VERSION"))).fix("Check the releases yourself: https://github.com/buzag/poposta/releases")),
        Ok(list) => {
            let newer: Vec<&Release> = list.iter().filter(|r| r.version > mine).collect();
            items.push(version_item(&list));
            for r in newer.iter().rev() {
                let minor = (r.version.0, r.version.1) != (mine.0, mine.1) && r.version.2 == 0;
                items.push(
                    item("releases", r.tag.clone(), Note, r.tag.clone(), format!("{}, {}", r.date, r.url))
                        .fix(if minor { "New minor version: read its notes, especially \"Upgrading from …\"." } else { "Patch release: fixes only." }),
                );
            }
            if let Some(latest) = newer.first() {
                let (a, b, _) = latest.version;
                items.push(
                    item("upgrade", "how", Note, "How", format!("image ghcr.io/buzag/poposta:{a}.{b}; back up first, the database only goes forward"))
                        .fix("Follow https://poposta.com/upgrade.md; its dry run shows the database changes before you upgrade."),
                );
            }
        }
    }
    finish("upgrade-check", items, flag(args, "--json"))
}

// ---------------------------------------------------------------------------
// State directory: files for the admin, instead of the log
// ---------------------------------------------------------------------------

pub const FIRST_KEY_FILE: &str = "first-admin-key.txt";
pub const SETUP_LINK_FILE: &str = "setup-link.txt";

/// POPOSTA_STATE_DIR (the Docker image sets /data/poposta), if set.
pub fn state_dir() -> Option<PathBuf> {
    std::env::var("POPOSTA_STATE_DIR").ok().filter(|d| !d.trim().is_empty()).map(PathBuf::from)
}

/// Writes a secret file readable only by its owner. None when there is no
/// state directory or it can't be written (the caller then logs the secret,
/// as before).
pub fn write_secret(name: &str, content: &str) -> Option<PathBuf> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let dir = state_dir()?;
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!(dir = %dir.display(), error = %e, "state directory");
        return None;
    }
    let path = dir.join(name);
    let r = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path).and_then(|mut f| f.write_all(content.as_bytes()));
    match r {
        Ok(()) => Some(path),
        Err(e) => {
            tracing::warn!(file = %path.display(), error = %e, "could not write");
            None
        }
    }
}

pub fn remove_state_file(name: &str) {
    if let Some(dir) = state_dir() {
        let _ = std::fs::remove_file(dir.join(name));
    }
}

/// How to read a state file: "docker exec poposta cat /data/poposta/…" in the
/// image, the path elsewhere. `otherwise` when there is no state directory.
pub fn where_is(name: &str, otherwise: &str) -> String {
    match state_dir() {
        Some(dir) if std::path::Path::new("/.dockerenv").exists() => format!("docker exec poposta cat {}", dir.join(name).display()),
        Some(dir) => format!("cat {}", dir.join(name).display()),
        None => otherwise.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(parse_version("v0.4.0"), Some((0, 4, 0)));
        assert_eq!(parse_version("1.12.3-rc1"), Some((1, 12, 3)));
        assert_eq!(parse_version("v0.4"), None);
        assert!(parse_version("0.10.0") > parse_version("0.9.9"));
    }

    #[test]
    fn public_addresses() {
        assert!(is_public("87.229.101.103".parse().unwrap()));
        assert!(!is_public("192.168.1.10".parse().unwrap()));
        assert!(!is_public("100.111.2.3".parse().unwrap()));
        assert!(is_public("2a01:4f8::1".parse().unwrap()));
        assert!(!is_public("fd7a:115c:a1e0::1".parse().unwrap()));
        assert!(!is_public("fe80::1".parse().unwrap()));
    }

    #[test]
    fn exit_codes() {
        let i = |s| item("x", "y", s, "t", "d");
        assert_eq!(exit_code(&[i(Good), i(Note)]), 0);
        assert_eq!(exit_code(&[i(Good), i(Warn)]), 1);
        assert_eq!(exit_code(&[i(Warn), i(Fail)]), 2);
    }

    #[test]
    fn args() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(check_args(&a(&["--json", "--domain", "x.com"]), &["--json"], &["--domain"], "u").is_ok());
        assert_eq!(value(&a(&["--domain", "Example.COM."]), "--domain").as_deref(), Some("example.com"));
    }
}

//! Private web mode: the web app, API and MCP server answer only to chosen
//! networks (LAN, NetBird, Tailscale…), while what the internet must reach
//! stays public on the same port: Let's Encrypt (TLS-ALPN, handled during the
//! TLS handshake, before any request), the MTA-STS policy and the health check.
//!
//! `POPOSTA_WEB_ALLOW=100.64.0.0/10,192.168.1.0/24` turns it on. Besides
//! addresses and CIDR ranges it understands `lan` (the private IPv4 ranges and
//! IPv6 ULA), `vpn` (100.64.0.0/10, used by NetBird and Tailscale, and
//! Tailscale's IPv6 range) and `localhost`.
//!
//! Behind a reverse proxy every request comes from the proxy, so the proxy's
//! own address must not open the door: list it in `POPOSTA_TRUSTED_PROXIES`
//! and PoPosta takes the visitor's address from `X-Forwarded-For` instead.

use axum::extract::{ConnectInfo, Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

/// An address range: network bits and prefix length (IPv4 kept as IPv4).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Net {
    addr: IpAddr,
    prefix: u8,
}

impl Net {
    fn contains(&self, ip: IpAddr) -> bool {
        match (self.addr, normalize(ip)) {
            (IpAddr::V4(n), IpAddr::V4(i)) => {
                let mask = if self.prefix == 0 { 0 } else { u32::MAX << (32 - self.prefix as u32) };
                u32::from(n) & mask == u32::from(i) & mask
            }
            (IpAddr::V6(n), IpAddr::V6(i)) => {
                let mask = if self.prefix == 0 { 0 } else { u128::MAX << (128 - self.prefix as u32) };
                u128::from(n) & mask == u128::from(i) & mask
            }
            _ => false,
        }
    }
}

impl std::fmt::Display for Net {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.addr, self.prefix)
    }
}

/// `::ffff:1.2.3.4` is the IPv4 address 1.2.3.4.
fn normalize(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    }
}

fn net(s: &str) -> Result<Net, String> {
    let (a, p) = match s.split_once('/') {
        Some((a, p)) => (a, Some(p)),
        None => (s, None),
    };
    let addr: IpAddr = a.trim().parse().map_err(|_| format!("{s} is not an IP address or range"))?;
    let addr = normalize(addr);
    let max = if addr.is_ipv4() { 32 } else { 128 };
    let prefix = match p {
        Some(p) => p.trim().parse::<u8>().ok().filter(|p| *p <= max).ok_or_else(|| format!("{s}: bad prefix length"))?,
        None => max,
    };
    Ok(Net { addr, prefix })
}

/// `lan`, `vpn`, `localhost`, addresses and ranges, separated by commas or spaces.
pub fn parse_list(s: &str) -> Result<Vec<Net>, String> {
    let mut out = Vec::new();
    for item in s.split([',', ' ', ';']).map(str::trim).filter(|i| !i.is_empty()) {
        match item.to_lowercase().as_str() {
            "lan" => out.extend(["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "fc00::/7"].map(|n| net(n).unwrap())),
            "vpn" | "netbird" | "tailscale" => out.extend(["100.64.0.0/10", "fd7a:115c:a1e0::/48"].map(|n| net(n).unwrap())),
            "localhost" => out.extend(["127.0.0.0/8", "::1/128"].map(|n| net(n).unwrap())),
            _ => out.push(net(item)?),
        }
    }
    Ok(out)
}

#[derive(Debug, Default)]
pub struct WebAccess {
    /// Empty: the web app is public.
    pub allow: Vec<Net>,
    pub trusted_proxies: Vec<Net>,
}

static GLOBAL: std::sync::OnceLock<Arc<WebAccess>> = std::sync::OnceLock::new();

/// The settings the server started with, for code that only has a request
/// (the visitor's address in the audit log).
pub fn global() -> Option<&'static Arc<WebAccess>> {
    GLOBAL.get()
}

pub fn set_global(w: Arc<WebAccess>) {
    let _ = GLOBAL.set(w);
}

impl WebAccess {
    pub fn from_env() -> anyhow::Result<WebAccess> {
        let get = |k: &str| std::env::var(k).unwrap_or_default();
        let allow = parse_list(&get("POPOSTA_WEB_ALLOW")).map_err(|e| anyhow::anyhow!("POPOSTA_WEB_ALLOW: {e}"))?;
        let trusted_proxies = parse_list(&get("POPOSTA_TRUSTED_PROXIES")).map_err(|e| anyhow::anyhow!("POPOSTA_TRUSTED_PROXIES: {e}"))?;
        Ok(WebAccess { allow, trusted_proxies })
    }

    pub fn is_private(&self) -> bool {
        !self.allow.is_empty()
    }

    /// A reverse proxy listed in POPOSTA_TRUSTED_PROXIES.
    pub fn is_trusted_proxy(&self, ip: IpAddr) -> bool {
        self.trusted(ip)
    }

    fn trusted(&self, ip: IpAddr) -> bool {
        self.trusted_proxies.iter().any(|n| n.contains(ip))
    }

    /// The visitor: the connecting address, or, when that is a trusted proxy,
    /// the last address in X-Forwarded-For that isn't one.
    pub fn client(&self, peer: IpAddr, forwarded_for: Option<&str>) -> IpAddr {
        if !self.trusted(peer) {
            return normalize(peer);
        }
        let Some(xff) = forwarded_for else { return normalize(peer) };
        let mut last = normalize(peer);
        for hop in xff.rsplit(',').map(str::trim) {
            let Ok(ip) = hop.parse::<IpAddr>() else { break };
            last = normalize(ip);
            if !self.trusted(ip) {
                break;
            }
        }
        last
    }

    pub fn allows(&self, ip: IpAddr) -> bool {
        !self.is_private() || self.allow.iter().any(|n| n.contains(ip))
    }

    /// One line for the log and `poposta-server doctor`.
    pub fn describe(&self) -> String {
        if !self.is_private() {
            return "public: the web app answers to everyone".into();
        }
        let list = self.allow.iter().map(Net::to_string).collect::<Vec<_>>().join(", ");
        format!("private: the web app answers only to {list}; the MTA-STS policy, the health check and Let's Encrypt stay public")
    }

    /// Ranges in the allowlist that would let the internet in anyway: Docker's
    /// port proxy (used for IPv6 and some setups) hands connections over from
    /// the container's gateway, so allowing the gateway allows everyone.
    pub fn risky_gateway(&self) -> Option<(IpAddr, Net)> {
        if !self.is_private() || !std::path::Path::new("/.dockerenv").exists() {
            return None;
        }
        let gw = default_gateway()?;
        self.allow.iter().find(|n| n.contains(gw)).map(|n| (gw, *n))
    }

    /// The container's gateway, when it is listed as a trusted proxy. That is
    /// right for a reverse proxy on the Docker host, but only while the port
    /// is published for that host alone (`-p 127.0.0.1:3000:3000`): Docker's
    /// port proxy hands every forwarded connection over from the gateway, so
    /// with the port open to others, anyone's X-Forwarded-For is believed.
    pub fn gateway_trusted(&self) -> Option<IpAddr> {
        if self.trusted_proxies.is_empty() || !std::path::Path::new("/.dockerenv").exists() {
            return None;
        }
        default_gateway().filter(|gw| self.trusted(*gw))
    }
}

/// The X-Forwarded-For chain of a request: every header line, in order,
/// as one list. A proxy may add its own line instead of extending the
/// client's; reading only the first line would then believe the client.
pub fn forwarded_for(headers: &axum::http::HeaderMap) -> Option<String> {
    let lines: Vec<&str> = headers.get_all("x-forwarded-for").iter().filter_map(|v| v.to_str().ok()).collect();
    (!lines.is_empty()).then(|| lines.join(", "))
}

/// Paths the internet may always reach.
fn always_public(path: &str) -> bool {
    matches!(path, "/healthz" | "/.well-known/mta-sts.txt")
}

pub async fn guard(State(access): State<Arc<WebAccess>>, req: Request, next: Next) -> Response {
    if !access.is_private() || always_public(req.uri().path()) {
        return next.run(req).await;
    }
    let peer = req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip());
    let xff = forwarded_for(req.headers());
    let allowed = peer.map(|p| access.allows(access.client(p, xff.as_deref()))).unwrap_or(false);
    if allowed {
        return next.run(req).await;
    }
    // Nothing about the app: just a refusal.
    (StatusCode::FORBIDDEN, [("cache-control", "no-store")], "Not available from this network.\n").into_response()
}

/// The default gateway from /proc/net/route (Linux), if any.
fn default_gateway() -> Option<IpAddr> {
    let text = std::fs::read_to_string("/proc/net/route").ok()?;
    for line in text.lines().skip(1) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() > 2 && f[1] == "00000000" {
            let g = u32::from_str_radix(f[2], 16).ok()?;
            return Some(IpAddr::V4(Ipv4Addr::from(g.swap_bytes())));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn ranges_and_aliases() {
        let a = WebAccess { allow: parse_list("vpn, 192.168.1.0/24 2001:db8::/32").unwrap(), trusted_proxies: vec![] };
        assert!(a.allows(ip("100.111.0.7")));
        assert!(a.allows(ip("192.168.1.200")));
        assert!(!a.allows(ip("192.168.2.1")));
        assert!(a.allows(ip("2001:db8::1")));
        assert!(a.allows(ip("::ffff:100.64.0.1")));
        assert!(!a.allows(ip("87.229.101.103")));
        assert!(!a.allows(ip("127.0.0.1")));
        assert!(WebAccess::default().allows(ip("87.229.101.103")));
        assert!(parse_list("10.0.0.0/33").is_err());
        assert!(parse_list("intranet").is_err());
    }

    #[test]
    fn every_forwarded_for_line_counts() {
        use axum::http::{HeaderMap, HeaderValue};
        let mut h = HeaderMap::new();
        assert_eq!(forwarded_for(&h), None);
        // The client's own line first, the proxy's line after it.
        h.append("x-forwarded-for", HeaderValue::from_static("10.0.0.5"));
        h.append("x-forwarded-for", HeaderValue::from_static("203.0.113.9"));
        let xff = forwarded_for(&h);
        assert_eq!(xff.as_deref(), Some("10.0.0.5, 203.0.113.9"));
        // So the visitor is the address the proxy saw, not the one the client claimed.
        let a = WebAccess { allow: parse_list("lan").unwrap(), trusted_proxies: parse_list("127.0.0.1").unwrap() };
        assert_eq!(a.client(ip("127.0.0.1"), xff.as_deref()), ip("203.0.113.9"));
        assert!(!a.allows(a.client(ip("127.0.0.1"), xff.as_deref())));
    }

    #[test]
    fn proxies() {
        let a = WebAccess { allow: parse_list("lan").unwrap(), trusted_proxies: parse_list("127.0.0.1").unwrap() };
        // Straight from the internet: X-Forwarded-For is ignored.
        assert_eq!(a.client(ip("87.229.101.103"), Some("10.0.0.5")), ip("87.229.101.103"));
        // Through the proxy: the visitor is the last hop before it.
        assert_eq!(a.client(ip("127.0.0.1"), Some("10.0.0.5, 203.0.113.9")), ip("203.0.113.9"));
        assert!(!a.allows(a.client(ip("127.0.0.1"), Some("203.0.113.9"))));
        assert!(a.allows(a.client(ip("127.0.0.1"), Some("10.0.0.5"))));
        // A proxy without the header: the proxy itself, which isn't allowed.
        assert!(!a.allows(a.client(ip("127.0.0.1"), None)));
    }
}

//! Requests to addresses that come from outside (images in mail, BIMI logos,
//! push services). They must never reach the server's own network: Stalwart's
//! management port, the LAN, a cloud metadata service.
//!
//! Each hop is checked: the name is resolved once, every address must be
//! public, and the connection goes to exactly that address (no second lookup
//! that DNS rebinding could change). Redirects are followed by hand and
//! checked the same way. Bodies are read up to a limit.

use reqwest::header::LOCATION;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

/// Not loopback, private, link-local, CGNAT/VPN, multicast, reserved, or the
/// IPv6 forms of those (IPv4-mapped, NAT64).
pub fn is_public(ip: IpAddr) -> bool {
    let ip = match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    };
    match ip {
        IpAddr::V4(a) => {
            let o = a.octets();
            !(a.is_private()
                || a.is_loopback()
                || a.is_link_local()
                || a.is_unspecified()
                || a.is_broadcast()
                || a.is_multicast()
                || o[0] == 0
                || o[0] >= 240
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
                || (o[0] == 192 && o[1] == 0 && o[2] == 0))
        }
        IpAddr::V6(a) => {
            let s = a.segments();
            !(a.is_loopback()
                || a.is_unspecified()
                || a.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00
                || (s[0] & 0xffc0) == 0xfe80
                || (s[0] == 0x64 && s[1] == 0xff9b)
                || (s[0] == 0x2001 && s[1] == 0xdb8))
        }
    }
}

/// Names that never point outside, whatever DNS says.
fn local_name(host: &str) -> bool {
    let h = host.to_lowercase();
    h == "localhost" || h.ends_with(".localhost") || h.ends_with(".local") || h.ends_with(".internal")
}

/// The one public address to connect to for `url`, or why not.
pub async fn resolve_public(url: &url::Url) -> Result<SocketAddr, String> {
    let port = url.port_or_known_default().ok_or("no port")?;
    match url.host() {
        Some(url::Host::Ipv4(ip)) => check(SocketAddr::new(IpAddr::V4(ip), port)),
        Some(url::Host::Ipv6(ip)) => check(SocketAddr::new(IpAddr::V6(ip), port)),
        Some(url::Host::Domain(d)) => {
            if local_name(d) {
                return Err("not a public address".into());
            }
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((d, port)).await.map_err(|e| format!("lookup failed: {e}"))?.collect();
            if addrs.is_empty() || addrs.iter().any(|a| !is_public(a.ip())) {
                return Err("not a public address".into());
            }
            Ok(addrs[0])
        }
        None => Err("no host".into()),
    }
}

fn check(a: SocketAddr) -> Result<SocketAddr, String> {
    if is_public(a.ip()) {
        Ok(a)
    } else {
        Err("not a public address".into())
    }
}

/// A client that connects to `addr` for `url`'s host and follows no redirects.
pub fn pinned_client(url: &url::Url, addr: SocketAddr, timeout: Duration, agent: &str) -> Result<reqwest::Client, String> {
    let mut b = reqwest::Client::builder().timeout(timeout).redirect(reqwest::redirect::Policy::none()).user_agent(agent);
    if let Some(url::Host::Domain(d)) = url.host() {
        b = b.resolve(d, addr);
    }
    b.build().map_err(|e| e.to_string())
}

pub struct Fetched {
    pub content_type: String,
    pub bytes: Vec<u8>,
}

/// GET with each hop checked, at most `redirects` redirects and `max` bytes.
pub async fn get(url: url::Url, https_only: bool, redirects: usize, max: usize, agent: &str) -> Result<Fetched, String> {
    let mut url = url;
    for _ in 0..=redirects {
        let allowed = if https_only { url.scheme() == "https" } else { matches!(url.scheme(), "http" | "https") };
        if !allowed {
            return Err("scheme not allowed".into());
        }
        let addr = resolve_public(&url).await?;
        let client = pinned_client(&url, addr, Duration::from_secs(10), agent)?;
        let mut resp = client.get(url.clone()).send().await.map_err(|e| e.to_string())?;
        if resp.status().is_redirection() {
            let to = resp.headers().get(LOCATION).and_then(|v| v.to_str().ok()).ok_or("redirect without a target")?;
            url = url.join(to).map_err(|_| "bad redirect")?;
            continue;
        }
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status()));
        }
        if resp.content_length().is_some_and(|n| n as usize > max) {
            return Err("too large".into());
        }
        let content_type = resp.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let mut bytes = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
            if bytes.len() + chunk.len() > max {
                return Err("too large".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        return Ok(Fetched { content_type, bytes });
    }
    Err("too many redirects".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn public_addresses() {
        for bad in [
            "127.0.0.1", "10.1.2.3", "172.17.0.1", "192.168.1.1", "100.111.0.7", "169.254.169.254", "0.0.0.0", "255.255.255.255",
            "::1", "::ffff:127.0.0.1", "::ffff:10.0.0.1", "fe80::1", "fd00::1", "64:ff9b::7f00:1", "::",
        ] {
            assert!(!is_public(ip(bad)), "{bad}");
        }
        for good in ["8.8.8.8", "1.1.1.1", "2a00:1450:4001::200e", "100.128.0.1"] {
            assert!(is_public(ip(good)), "{good}");
        }
    }

    #[tokio::test]
    async fn literal_hosts_are_checked() {
        for u in ["http://127.0.0.1:8080/", "http://[::ffff:127.0.0.1]:8080/", "https://localhost/", "https://x.internal/", "http://[fe80::1]/"] {
            assert!(resolve_public(&url::Url::parse(u).unwrap()).await.is_err(), "{u}");
        }
    }
}

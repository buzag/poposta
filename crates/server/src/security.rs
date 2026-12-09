//! Browser security headers and per-address limits.
//!
//! The limits work like fail2ban, inside PoPosta so they protect every
//! install (Docker on any host, behind a proxy or not) without log parsing or
//! firewall access:
//! - every address gets a generous request budget (floods, not people, hit it);
//! - the sign-in pages get a smaller one;
//! - an address that keeps presenting wrong API keys or sign-in links is
//!   refused for a while.
//!
//! Counters live in memory: a restart forgets them, which is fine for this.

use crate::webaccess::WebAccess;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A token bucket: `burst` requests at once, refilled at `per_sec`.
#[derive(Clone, Copy)]
struct Rate {
    burst: f64,
    per_sec: f64,
}

/// All requests from one address: a thread with many images or a busy
/// office behind one NAT stays far below this.
const ALL: Rate = Rate { burst: 600.0, per_sec: 20.0 };
/// Sign-in pages: 20 at once, then one every 10 seconds.
const SIGN_IN: Rate = Rate { burst: 20.0, per_sec: 0.1 };
/// Wrong keys or links within `FAILURE_WINDOW` before the address is refused.
const MAX_FAILURES: u32 = 10;
const FAILURE_WINDOW: Duration = Duration::from_secs(15 * 60);
const BLOCK: Duration = Duration::from_secs(15 * 60);
/// Past this many addresses, forget the quiet ones.
const MAX_TRACKED: usize = 50_000;

struct Bucket {
    tokens: f64,
    at: Instant,
}

impl Bucket {
    fn new(r: Rate, now: Instant) -> Self {
        Bucket { tokens: r.burst, at: now }
    }

    fn take(&mut self, r: Rate, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.at).as_secs_f64();
        self.tokens = (self.tokens + elapsed * r.per_sec).min(r.burst);
        self.at = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

struct Entry {
    all: Bucket,
    sign_in: Bucket,
    failures: u32,
    failures_since: Instant,
    blocked_until: Option<Instant>,
    last_seen: Instant,
}

impl Entry {
    fn new(now: Instant) -> Self {
        Entry {
            all: Bucket::new(ALL, now),
            sign_in: Bucket::new(SIGN_IN, now),
            failures: 0,
            failures_since: now,
            blocked_until: None,
            last_seen: now,
        }
    }
}

#[derive(Debug, PartialEq)]
enum Verdict {
    Ok,
    TooMany,
    Blocked(Duration),
}

#[derive(Default)]
pub struct Limiter {
    entries: Mutex<HashMap<IpAddr, Entry>>,
}

impl Limiter {
    fn check(&self, ip: IpAddr, sign_in: bool, now: Instant) -> Verdict {
        let mut map = self.entries.lock().unwrap();
        if map.len() > MAX_TRACKED {
            map.retain(|_, e| {
                now.saturating_duration_since(e.last_seen) < FAILURE_WINDOW || e.blocked_until.is_some_and(|b| b > now)
            });
        }
        let e = map.entry(ip).or_insert_with(|| Entry::new(now));
        e.last_seen = now;
        if let Some(until) = e.blocked_until {
            if until > now {
                return Verdict::Blocked(until - now);
            }
            e.blocked_until = None;
            e.failures = 0;
        }
        if !e.all.take(ALL, now) || (sign_in && !e.sign_in.take(SIGN_IN, now)) {
            return Verdict::TooMany;
        }
        Verdict::Ok
    }

    /// Counts a wrong key or link; true when this one blocks the address.
    fn failed(&self, ip: IpAddr, now: Instant) -> bool {
        let mut map = self.entries.lock().unwrap();
        let e = map.entry(ip).or_insert_with(|| Entry::new(now));
        if now.saturating_duration_since(e.failures_since) > FAILURE_WINDOW {
            e.failures = 0;
            e.failures_since = now;
        }
        e.failures += 1;
        if e.failures >= MAX_FAILURES && e.blocked_until.is_none() {
            e.blocked_until = Some(now + BLOCK);
            return true;
        }
        false
    }
}

pub struct Limits {
    pub access: Arc<WebAccess>,
    pub limiter: Limiter,
}

fn is_sign_in(path: &str) -> bool {
    path.starts_with("/auth/") || path.starts_with("/setup/")
}

/// Pages that take a secret in the path and send wrong ones to /login.
fn is_link(path: &str) -> bool {
    path.starts_with("/auth/link/") || path.starts_with("/setup/")
}

fn exempt(ip: IpAddr) -> bool {
    ip.is_loopback()
}

/// Behind a reverse proxy that isn't in POPOSTA_TRUSTED_PROXIES every visitor
/// seems to come from the proxy; limiting it would lock everyone out.
fn untrusted_proxy(access: &WebAccess, peer: IpAddr, forwarded: bool, client: IpAddr) -> bool {
    let private = match peer.to_canonical() {
        IpAddr::V4(v4) => v4.is_private() || v4.is_loopback(),
        IpAddr::V6(v6) => v6.is_loopback() || (v6.segments()[0] & 0xfe00) == 0xfc00,
    };
    forwarded && private && client == access.client(peer, None)
}

pub async fn limit(State(l): State<Arc<Limits>>, req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    let Some(peer) = req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip()) else {
        return next.run(req).await;
    };
    let xff = req.headers().get("x-forwarded-for").and_then(|v| v.to_str().ok());
    let ip = l.access.client(peer, xff);
    if path == "/healthz" || exempt(ip) || untrusted_proxy(&l.access, peer, xff.is_some(), ip) {
        return next.run(req).await;
    }
    match l.limiter.check(ip, is_sign_in(&path), Instant::now()) {
        Verdict::Ok => {}
        Verdict::TooMany => {
            return refuse(Duration::from_secs(10), "Too many requests from your address. Wait a little and try again.\n");
        }
        Verdict::Blocked(left) => {
            return refuse(left, "Too many failed sign-in attempts from your address. Try again later.\n");
        }
    }
    let bearer = req.headers().contains_key(header::AUTHORIZATION);
    let res = next.run(req).await;
    let failed = (bearer && res.status() == StatusCode::UNAUTHORIZED)
        || (is_link(&path) && res.headers().get(header::LOCATION).is_some_and(|v| v == "/login"));
    if failed && l.limiter.failed(ip, Instant::now()) {
        tracing::warn!(%ip, minutes = BLOCK.as_secs() / 60, "blocked an address after repeated wrong API keys or sign-in links");
    }
    res
}

fn refuse(retry: Duration, text: &'static str) -> Response {
    let secs = retry.as_secs().max(1).to_string();
    (
        StatusCode::TOO_MANY_REQUESTS,
        [(header::RETRY_AFTER, secs), (header::CACHE_CONTROL, "no-store".to_string())],
        text,
    )
        .into_response()
}

/// Browsers say where a request comes from. A change (POST, PUT, DELETE…)
/// or a live connection started by another site's page is refused, so the
/// session cookie can't be used from there. Requests without an Origin
/// header (bots, scripts, MCP clients) carry no browser cookie risk and pass.
pub async fn same_origin(State(public_url): State<Arc<String>>, req: Request, next: Next) -> Response {
    let changes = !matches!(*req.method(), axum::http::Method::GET | axum::http::Method::HEAD | axum::http::Method::OPTIONS);
    let websocket = req.headers().get(header::UPGRADE).is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"));
    if changes || websocket {
        if let Some(origin) = req.headers().get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
            // The public URL, or the host the browser asked for (a reverse
            // proxy may rewrite Host and put the original in X-Forwarded-Host).
            let hosts = [header::HOST.as_str(), "x-forwarded-host"].map(|h| req.headers().get(h).and_then(|v| v.to_str().ok()).unwrap_or(""));
            let ok = origin.eq_ignore_ascii_case(public_url.trim_end_matches('/')) || hosts.iter().any(|h| origin_matches(origin, h));
            if !ok {
                return (StatusCode::FORBIDDEN, [(header::CACHE_CONTROL, "no-store")], "Requests from other sites are not accepted.\n").into_response();
            }
        }
    }
    next.run(req).await
}

/// `https://mail.example.com` (or with a port) against the Host header.
fn origin_matches(origin: &str, host: &str) -> bool {
    let Some(authority) = origin.split_once("://").map(|(_, a)| a) else { return false };
    !host.is_empty() && authority.eq_ignore_ascii_case(host)
}

/// The page may load scripts only from PoPosta itself (the inline ones are
/// Leptos' start-up and the theme preference), styles and fonts also from
/// Google Fonts, and nothing may be embedded from elsewhere. Mail HTML gets
/// its own, stricter policy inside its sandboxed frame.
const CSP: &str = "default-src 'self'; \
    script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval'; \
    style-src 'self' 'unsafe-inline' https://fonts.googleapis.com; \
    font-src 'self' https://fonts.gstatic.com; \
    img-src 'self' data: blob:; \
    connect-src 'self'; \
    object-src 'none'; \
    base-uri 'self'; \
    frame-ancestors 'self'";

/// Added to every response that doesn't set its own.
pub async fn headers(State(https): State<bool>, req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    let mut set = |name: &'static str, value: &'static str| {
        if !h.contains_key(name) {
            h.insert(name, HeaderValue::from_static(value));
        }
    };
    set("content-security-policy", CSP);
    // Other sites can't show PoPosta in a frame and trick clicks.
    set("x-frame-options", "SAMEORIGIN");
    set("x-content-type-options", "nosniff");
    // Links in mail don't tell the other site which PoPosta page you were on.
    set("referrer-policy", "no-referrer");
    set("permissions-policy", "camera=(), microphone=(), geolocation=(), payment=(), usb=()");
    set("cross-origin-opener-policy", "same-origin");
    if https {
        set("strict-transport-security", "max-age=31536000");
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn requests_are_budgeted() {
        let l = Limiter::default();
        let t = Instant::now();
        let a = ip("203.0.113.5");
        for _ in 0..SIGN_IN.burst as usize {
            assert_eq!(l.check(a, true, t), Verdict::Ok);
        }
        assert_eq!(l.check(a, true, t), Verdict::TooMany);
        // Other pages still work, and the sign-in budget refills.
        assert_eq!(l.check(a, false, t), Verdict::Ok);
        assert_eq!(l.check(a, true, t + Duration::from_secs(11)), Verdict::Ok);
        // Another address has its own budget.
        assert_eq!(l.check(ip("203.0.113.6"), true, t), Verdict::Ok);
    }

    #[test]
    fn flood_is_cut() {
        let l = Limiter::default();
        let t = Instant::now();
        let a = ip("198.51.100.1");
        let ok = (0..1000).filter(|_| l.check(a, false, t) == Verdict::Ok).count();
        assert_eq!(ok, ALL.burst as usize);
        assert_eq!(l.check(a, false, t + Duration::from_secs(1)), Verdict::Ok);
    }

    #[test]
    fn repeated_failures_block() {
        let l = Limiter::default();
        let t = Instant::now();
        let a = ip("192.0.2.7");
        for i in 1..MAX_FAILURES {
            assert!(!l.failed(a, t), "blocked after {i}");
        }
        assert!(l.failed(a, t));
        assert!(matches!(l.check(a, false, t + Duration::from_secs(60)), Verdict::Blocked(_)));
        assert_eq!(l.check(ip("192.0.2.8"), false, t), Verdict::Ok);
        // The block ends and the count starts over.
        assert_eq!(l.check(a, false, t + BLOCK + Duration::from_secs(1)), Verdict::Ok);
        assert!(!l.failed(a, t + BLOCK + Duration::from_secs(2)));
    }

    #[test]
    fn old_failures_are_forgotten() {
        let l = Limiter::default();
        let t = Instant::now();
        let a = ip("192.0.2.9");
        for _ in 1..MAX_FAILURES {
            l.failed(a, t);
        }
        assert!(!l.failed(a, t + FAILURE_WINDOW + Duration::from_secs(1)));
    }

    #[test]
    fn origins() {
        assert!(origin_matches("https://mail.example.com", "mail.example.com"));
        assert!(origin_matches("http://localhost:3000", "localhost:3000"));
        assert!(!origin_matches("https://evil.example.com", "mail.example.com"));
        assert!(!origin_matches("null", "mail.example.com"));
        assert!(!origin_matches("https://mail.example.com.evil.com", "mail.example.com"));
    }

    #[test]
    fn proxy_without_trust() {
        let access = WebAccess::default();
        let p = ip("172.17.0.1");
        assert!(untrusted_proxy(&access, p, true, access.client(p, Some("203.0.113.5"))));
        assert!(!untrusted_proxy(&access, p, false, p));
        // Someone on the internet can't use the header to skip the limits.
        let x = ip("203.0.113.5");
        assert!(!untrusted_proxy(&access, x, true, access.client(x, Some("10.0.0.1"))));
    }
}

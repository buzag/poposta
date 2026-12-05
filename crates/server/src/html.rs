//! Mail HTML cleaning (ammonia) and the remote-image proxy. Cleaned HTML is
//! shown in a sandboxed iframe with no scripts; remote images are blocked
//! until the user asks for them, and then load through the proxy.

use crate::access;
use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError};
use crate::AppState;
use axum::extract::{Query, State};
use axum::http::{header, HeaderValue};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub fn proxy_url(remote: &str) -> String {
    format!(
        "/api/v1/image-proxy?url={}&{}",
        poposta_stalwart::urlencode(remote),
        access::signed_query(remote)
    )
}

/// Returns (clean html, had remote images).
pub fn clean(html: &str, cids: HashMap<String, String>, show_images: bool) -> (String, bool) {
    let remote = Arc::new(AtomicBool::new(false));
    let flag = remote.clone();
    let mut b = ammonia::Builder::default();
    b.add_tags(["font", "center", "span", "div", "table", "thead", "tbody", "tfoot", "tr", "td", "th", "img", "hr"])
        .add_generic_attributes(["style", "align", "valign", "bgcolor", "width", "height", "border", "cellpadding", "cellspacing", "color", "dir", "class"])
        .add_tag_attributes("img", ["src", "alt", "width", "height"])
        .add_tag_attributes("font", ["face", "size", "color"])
        .url_schemes(HashSet::from(["http", "https", "mailto", "tel", "cid"]))
        .set_tag_attribute_value("a", "target", "_blank")
        .attribute_filter(move |element, attribute, value| {
            match (element, attribute) {
                ("img", "src") => {
                    if let Some(cid) = value.strip_prefix("cid:") {
                        return cids.get(cid).map(|u| Cow::Owned(u.clone()));
                    }
                    if value.starts_with("http://") || value.starts_with("https://") {
                        flag.store(true, Ordering::Relaxed);
                        return show_images.then(|| Cow::Owned(proxy_url(value)));
                    }
                    None
                }
                // CSS can fetch remote resources (tracking); keep only url-free styles.
                (_, "style") if value.to_lowercase().contains("url(") || value.to_lowercase().contains("expression(") => None,
                _ => Some(Cow::Borrowed(value)),
            }
        });
    let out = b.clean(html).to_string();
    (out, remote.load(Ordering::Relaxed))
}

/// Sanitises HTML written in the PoPosta composer (rich text from the
/// browser, possibly pasted from elsewhere) before it is stored or sent.
pub fn clean_compose(html: &str) -> String {
    let mut b = ammonia::Builder::default();
    b.add_tags(["font", "span", "div", "u", "s", "strike", "hr", "center"])
        // Table layout attributes keep forwarded mail looking like the original.
        .add_generic_attributes(["style", "align", "valign", "dir", "width", "height", "bgcolor", "border", "cellpadding", "cellspacing"])
        .add_tag_attributes("font", ["color", "face", "size"])
        .url_schemes(HashSet::from(["http", "https", "mailto", "tel"]))
        .set_tag_attribute_value("a", "target", "_blank")
        .attribute_filter(|_, attribute, value| {
            if attribute == "style" && (value.to_lowercase().contains("url(") || value.to_lowercase().contains("expression(")) {
                None
            } else {
                Some(Cow::Borrowed(value))
            }
        });
    b.clean(html).to_string()
}

#[derive(Deserialize)]
pub struct ProxyQuery {
    url: String,
    exp: i64,
    sig: String,
}

pub fn forbidden_host(host: &str) -> bool {
    let h = host.trim_matches(['[', ']']).to_lowercase();
    if h == "localhost" || h.ends_with(".local") || h.ends_with(".internal") {
        return true;
    }
    match h.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() || ip.octets()[0] == 100,
        Ok(IpAddr::V6(ip)) => ip.is_loopback() || ip.is_unspecified() || (ip.segments()[0] & 0xfe00) == 0xfc00,
        Err(_) => false,
    }
}

/// Fetches a remote image on the user's behalf so senders never see the
/// reader's IP. Only signed URLs from our own cleaned HTML are accepted.
pub async fn image_proxy(State(_s): State<AppState>, _user: Option<CurrentUser>, Query(q): Query<ProxyQuery>) -> ApiResult<Response> {
    if !access::verify(&q.url, q.exp, &q.sig) {
        return Err(AppError::Forbidden("Invalid image link".into()));
    }
    let url = url::Url::parse(&q.url).map_err(|_| AppError::BadRequest("Bad URL".into()))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().map(forbidden_host).unwrap_or(true) {
        return Err(AppError::Forbidden("Blocked image host".into()));
    }
    // Resolve and refuse private targets (basic SSRF guard).
    let host = url.host_str().unwrap_or("").to_string();
    let port = url.port_or_known_default().unwrap_or(443);
    if let Ok(addrs) = tokio::net::lookup_host((host.as_str(), port)).await {
        for a in addrs {
            if forbidden_host(&a.ip().to_string()) {
                return Err(AppError::Forbidden("Blocked image host".into()));
            }
        }
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::limited(3))
        .user_agent("PoPosta image proxy")
        .build()
        .map_err(anyhow::Error::from)?;
    let resp = client.get(url).send().await.map_err(|e| AppError::NotFound(format!("Image unavailable: {e}")))?;
    let ctype = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    if !ctype.starts_with("image/") || ctype.contains("svg") {
        return Err(AppError::Forbidden("Not an image".into()));
    }
    let bytes = resp.bytes().await.map_err(anyhow::Error::from)?;
    if bytes.len() > 10 * 1024 * 1024 {
        return Err(AppError::Forbidden("Image too large".into()));
    }
    let mut out = bytes.into_response();
    out.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_str(&ctype).unwrap_or(HeaderValue::from_static("image/png")));
    out.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=86400"));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_scripts_and_blocks_remote_images() {
        let (out, remote) = clean(
            r#"<p onclick="x()">Hi<script>alert(1)</script></p><img src="https://t.example/p.gif"><img src="cid:logo1"><style>body{}</style>"#,
            HashMap::from([("logo1".to_string(), "/api/v1/attachments/x".to_string())]),
            false,
        );
        assert!(remote);
        assert!(!out.contains("script"));
        assert!(!out.contains("onclick"));
        assert!(!out.contains("t.example"));
        assert!(out.contains("/api/v1/attachments/x"));
        assert!(!out.contains("body{}"));
    }

    #[test]
    fn compose_html_keeps_formatting_drops_scripts() {
        let out = clean_compose(r#"<p><b>Hi</b> <a href="https://x.test" onclick="x()">link</a></p><script>alert(1)</script><ul><li>one</li></ul>"#);
        assert!(out.contains("<b>Hi</b>"));
        assert!(out.contains("<li>one</li>"));
        assert!(!out.contains("script") && !out.contains("onclick"));
    }

    #[test]
    fn private_hosts_blocked() {
        assert!(forbidden_host("127.0.0.1"));
        assert!(forbidden_host("10.1.2.3"));
        assert!(forbidden_host("localhost"));
        assert!(!forbidden_host("example.com"));
    }
}

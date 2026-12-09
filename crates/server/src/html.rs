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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub fn proxy_url(remote: &str) -> String {
    format!(
        "/api/v1/image-proxy?url={}&{}",
        poposta_stalwart::urlencode(remote),
        access::signed_query(&format!("img|{remote}"))
    )
}

/// Returns (clean html, had remote images).
pub fn clean(html: &str, cids: HashMap<String, String>, show_images: bool) -> (String, bool) {
    let remote = Arc::new(AtomicBool::new(false));
    let flag = remote.clone();
    let mut b = ammonia::Builder::default();
    b.add_tags(["font", "center", "span", "div", "table", "thead", "tbody", "tfoot", "tr", "td", "th", "img", "hr"])
        .add_generic_attributes(["style", "align", "valign", "bgcolor", "width", "height", "border", "cellpadding", "cellspacing", "color", "dir"])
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
                (_, "style") => safe_style(value).map(Cow::Owned),
                _ => Some(Cow::Borrowed(value)),
            }
        });
    let out = b.clean(html).to_string();
    (out, remote.load(Ordering::Relaxed))
}

/// CSS properties mail may use: text, colour, spacing, borders, table sizes.
/// Not position, z-index, transforms or backgrounds with images: forwarded
/// mail and drafts are shown in the app's own page, where those could cover
/// it with a fake screen, and anything that loads a URL could track readers.
const STYLE_PROPS: &[&str] = &[
    "color", "background-color", "font", "font-family", "font-size", "font-weight", "font-style", "font-variant",
    "text-align", "text-decoration", "text-indent", "text-transform", "line-height", "letter-spacing", "word-spacing",
    "white-space", "word-break", "overflow-wrap", "word-wrap", "vertical-align", "direction", "list-style-type",
    "margin", "margin-top", "margin-right", "margin-bottom", "margin-left",
    "padding", "padding-top", "padding-right", "padding-bottom", "padding-left",
    "border", "border-top", "border-right", "border-bottom", "border-left", "border-color", "border-style", "border-width",
    "border-radius", "border-collapse", "border-spacing",
    "width", "max-width", "min-width", "height", "max-height", "min-height", "display", "table-layout",
];

/// Keeps the allowed declarations of a style attribute, without anything
/// that could load a URL (`url(`, `image-set(`, CSS escapes that spell them).
pub fn safe_style(style: &str) -> Option<String> {
    let mut out = Vec::new();
    for decl in style.split(';') {
        let Some((prop, value)) = decl.split_once(':') else { continue };
        let prop = prop.trim().to_ascii_lowercase();
        let value = value.trim();
        let low = value.to_ascii_lowercase();
        let risky = ["url", "image", "expression", "var(", "attr(", "@", "\\", "/*", "<", "position", "fixed"].iter().any(|w| low.contains(w));
        if STYLE_PROPS.contains(&prop.as_str()) && !risky && !value.is_empty() {
            out.push(format!("{prop}: {value}"));
        }
    }
    (!out.is_empty()).then(|| out.join("; "))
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
        .attribute_filter(|_, attribute, value| if attribute == "style" { safe_style(value).map(Cow::Owned) } else { Some(Cow::Borrowed(value)) });
    b.clean(html).to_string()
}

#[derive(Deserialize)]
pub struct ProxyQuery {
    url: String,
    exp: i64,
    sig: String,
}

/// Fetches a remote image on the user's behalf so senders never see the
/// reader's IP. Only signed URLs from our own cleaned HTML are accepted.
pub async fn image_proxy(State(_s): State<AppState>, _user: Option<CurrentUser>, Query(q): Query<ProxyQuery>) -> ApiResult<Response> {
    if !access::verify(&format!("img|{}", q.url), q.exp, &q.sig) {
        return Err(AppError::Forbidden("Invalid image link".into()));
    }
    let url = url::Url::parse(&q.url).map_err(|_| AppError::BadRequest("Bad URL".into()))?;
    // Every hop must be a public address: never the server's own network.
    let got = crate::outbound::get(url, false, 3, MAX_IMAGE, "PoPosta image proxy")
        .await
        .map_err(|e| AppError::NotFound(format!("Image unavailable: {e}")))?;
    let ctype = got.content_type;
    if !ctype.starts_with("image/") || ctype.contains("svg") {
        return Err(AppError::Forbidden("Not an image".into()));
    }
    let mut out = got.bytes.into_response();
    let h = out.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_str(&ctype).unwrap_or(HeaderValue::from_static("image/png")));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=86400"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; sandbox"));
    Ok(out)
}

const MAX_IMAGE: usize = 10 * 1024 * 1024;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styles() {
        assert_eq!(safe_style("color: red; font-weight:bold").as_deref(), Some("color: red; font-weight: bold"));
        assert_eq!(safe_style("position:fixed; z-index:9; top:0; color:red").as_deref(), Some("color: red"));
        assert_eq!(safe_style("background-color: u\\72l(https://t.example/x)"), None);
        assert_eq!(safe_style("background-image: image-set('https://t.example/x' 1x)"), None);
        assert_eq!(safe_style("background: url(https://t.example/x)"), None);
        assert_eq!(safe_style("display:none").as_deref(), Some("display: none"));
    }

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

}

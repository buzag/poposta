//! JSON calls to /api/v1. Only the browser talks to the API; on the server
//! these futures never resolve (data loads after hydration).

use serde::de::DeserializeOwned;
use serde::Serialize;

#[derive(Clone, Debug)]
pub struct ApiErr {
    pub status: u16,
    pub message: String,
    /// Raw JSON body for structured errors (e.g. a send conflict).
    pub body: Option<serde_json::Value>,
}

impl std::fmt::Display for ApiErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

pub type ApiResult<T> = Result<T, ApiErr>;

pub const BASE: &str = "/api/v1";

thread_local! {
    static LOADING: std::cell::Cell<Option<leptos::prelude::RwSignal<u32>>> = const { std::cell::Cell::new(None) };
}

/// Counts GET requests in flight into `sig` (shown as the loading indicator).
pub fn track_loading(sig: leptos::prelude::RwSignal<u32>) {
    LOADING.with(|l| l.set(Some(sig)));
}

/// Keeps the loading count up while a request runs, even if it is dropped.
#[cfg_attr(not(feature = "hydrate"), allow(dead_code))]
struct Busy;
#[cfg_attr(not(feature = "hydrate"), allow(dead_code))]
impl Busy {
    fn start() -> Busy {
        use leptos::prelude::*;
        if let Some(s) = LOADING.with(|l| l.get()) {
            s.try_update(|n| *n += 1);
        }
        Busy
    }
}
impl Drop for Busy {
    fn drop(&mut self) {
        use leptos::prelude::*;
        if let Some(s) = LOADING.with(|l| l.get()) {
            s.try_update(|n| *n = n.saturating_sub(1));
        }
    }
}

pub fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(feature = "hydrate")]
mod imp {
    use super::*;
    use gloo_net::http::{Request, RequestBuilder, Response};

    async fn finish<T: DeserializeOwned>(r: Result<Response, gloo_net::Error>) -> ApiResult<T> {
        let resp = r.map_err(|e| ApiErr { status: 0, message: format!("Network error: {e}"), body: None })?;
        let status = resp.status();
        if status == 401 {
            let path = web_sys::window()
                .and_then(|w| w.location().pathname().ok())
                .unwrap_or_default();
            if path != "/login" {
                let _ = web_sys::window().map(|w| w.location().set_href(&format!("/login?return_to={}", enc(&path))));
            }
            return Err(ApiErr { status, message: "Please sign in".into(), body: None });
        }
        if !(200..300).contains(&status) {
            let body: Option<serde_json::Value> = resp.json().await.ok();
            let message = body
                .as_ref()
                .and_then(|b| b.get("message"))
                .and_then(|m| m.as_str())
                .unwrap_or("Request failed")
                .to_string();
            return Err(ApiErr { status, message, body });
        }
        resp.json::<T>()
            .await
            .map_err(|e| ApiErr { status, message: format!("Bad response: {e}"), body: None })
    }

    fn with_body<B: Serialize>(b: RequestBuilder, body: &B) -> Result<Request, ApiErr> {
        b.json(body).map_err(|e| ApiErr { status: 0, message: e.to_string(), body: None })
    }

    pub async fn get<T: DeserializeOwned>(path: &str) -> ApiResult<T> {
        let _busy = Busy::start();
        finish(Request::get(&format!("{BASE}{path}")).send().await).await
    }
    pub async fn post<B: Serialize, T: DeserializeOwned>(path: &str, body: &B) -> ApiResult<T> {
        let req = with_body(Request::post(&format!("{BASE}{path}")), body)?;
        finish(req.send().await).await
    }
    pub async fn put<B: Serialize, T: DeserializeOwned>(path: &str, body: &B) -> ApiResult<T> {
        let req = with_body(Request::put(&format!("{BASE}{path}")), body)?;
        finish(req.send().await).await
    }
    pub async fn delete<T: DeserializeOwned>(path: &str) -> ApiResult<T> {
        finish(Request::delete(&format!("{BASE}{path}")).send().await).await
    }
    /// Uploads a file as the raw request body (name in X-Filename).
    pub async fn upload_file<T: DeserializeOwned>(path: &str, file: web_sys::File) -> ApiResult<T> {
        let mime = if file.type_().is_empty() { "application/octet-stream".to_string() } else { file.type_() };
        let req = Request::post(&format!("{BASE}{path}"))
            .header("content-type", &mime)
            .header("x-filename", &enc(&file.name()))
            .body(wasm_bindgen::JsValue::from(file))
            .map_err(|e| ApiErr { status: 0, message: e.to_string(), body: None })?;
        finish(req.send().await).await
    }
}

#[cfg(not(feature = "hydrate"))]
mod imp {
    use super::*;
    pub async fn get<T: DeserializeOwned>(_: &str) -> ApiResult<T> {
        std::future::pending().await
    }
    pub async fn post<B: Serialize, T: DeserializeOwned>(_: &str, _: &B) -> ApiResult<T> {
        std::future::pending().await
    }
    pub async fn put<B: Serialize, T: DeserializeOwned>(_: &str, _: &B) -> ApiResult<T> {
        std::future::pending().await
    }
    pub async fn delete<T: DeserializeOwned>(_: &str) -> ApiResult<T> {
        std::future::pending().await
    }
}

pub use imp::{delete, get, post, put};
#[cfg(feature = "hydrate")]
pub use imp::upload_file;

//! Small shared UI pieces.

use leptos::prelude::*;

/// A mailbox's icon (admin-uploaded image) or its initials.
#[component]
pub fn MailboxMark(#[prop(into)] mark: String, #[prop(into)] icon: Option<String>, #[prop(optional)] big: bool) -> impl IntoView {
    let class = if big { "workspace-mark big" } else { "workspace-mark" };
    match icon {
        Some(src) => view! { <img class=format!("{class} img") src=src alt=""/> }.into_any(),
        None => view! { <span class=class>{mark}</span> }.into_any(),
    }
}

/// A mailbox as a small coloured chip (its icon or initials, then its name):
/// tells conversations from different mailboxes apart in the All view.
#[component]
pub fn MailboxChip(inbox: poposta_api_types::InboxInfo) -> impl IntoView {
    let color = poposta_core::display::avatar_color(&inbox.address);
    let title = format!("{} <{}>", inbox.display_name, inbox.address);
    let class = format!("mbx-chip av-{color}");
    view! {
        <span class=class title=title>
            {match inbox.icon {
                Some(src) => view! { <img class="mbx-mark" src=src alt=""/> }.into_any(),
                None => view! { <span class="mbx-mark">{inbox.mark.clone()}</span> }.into_any(),
            }}
            <span class="mbx-name">{inbox.display_name.clone()}</span>
        </span>
    }
}

/// Reads the first image from a file input, crops it to a centred square and
/// scales it to 128×128, returning a PNG data URL. Ok(None) if nothing picked.
pub async fn crop_icon_from_input(ev: &leptos::ev::Event) -> Result<Option<String>, String> {
    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::JsCast;
        let input = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok())
            .ok_or("No file input")?;
        let Some(file) = input.files().and_then(|f| f.get(0)) else { return Ok(None) };
        input.set_value("");
        if !file.type_().starts_with("image/") {
            return Err("Pick an image file".into());
        }
        let url = web_sys::Url::create_object_url_with_blob(&file).map_err(|_| "Cannot read the file")?;
        let img = web_sys::HtmlImageElement::new().map_err(|_| "Cannot read the image")?;
        let loaded = js_sys::Promise::new(&mut |resolve, reject| {
            img.set_onload(Some(&resolve));
            img.set_onerror(Some(&reject));
        });
        img.set_src(&url);
        let res = wasm_bindgen_futures::JsFuture::from(loaded).await;
        let _ = web_sys::Url::revoke_object_url(&url);
        res.map_err(|_| "That image could not be opened")?;
        let (w, h) = (img.natural_width() as f64, img.natural_height() as f64);
        let side = w.min(h);
        let doc = web_sys::window().and_then(|w| w.document()).ok_or("No document")?;
        let canvas = doc
            .create_element("canvas")
            .ok()
            .and_then(|c| c.dyn_into::<web_sys::HtmlCanvasElement>().ok())
            .ok_or("No canvas")?;
        canvas.set_width(128);
        canvas.set_height(128);
        let g = canvas
            .get_context("2d")
            .ok()
            .flatten()
            .and_then(|c| c.dyn_into::<web_sys::CanvasRenderingContext2d>().ok())
            .ok_or("No 2D context")?;
        g.set_image_smoothing_enabled(true);
        g.draw_image_with_html_image_element_and_sw_and_sh_and_dx_and_dy_and_dw_and_dh(
            &img, (w - side) / 2.0, (h - side) / 2.0, side, side, 0.0, 0.0, 128.0, 128.0,
        )
        .map_err(|_| "Could not resize the image")?;
        canvas.to_data_url_with_type("image/png").map(Some).map_err(|_| "Could not encode the image".into())
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = ev;
        Ok(None)
    }
}

pub fn copy_text(text: &str) {
    #[cfg(feature = "hydrate")]
    {
        if let Some(w) = web_sys::window() {
            let _ = w.navigator().clipboard().write_text(text);
        }
    }
    #[cfg(not(feature = "hydrate"))]
    let _ = text;
}

/// A bar across the top and a "Loading…" note while data takes a moment
/// (after a short delay, so quick loads don't flicker). After a few
/// seconds it says the connection is slow.
#[component]
pub fn LoadingIndicator() -> impl IntoView {
    let ctx = crate::state::ctx();
    let busy = Memo::new(move |_| ctx.loading.get() > 0);
    let shown = RwSignal::new(0u8); // 0 hidden, 1 loading, 2 slow
    let seq = StoredValue::new(0u64);
    Effect::new(move |_| {
        let b = busy.get();
        let g = seq.get_value() + 1;
        seq.set_value(g);
        if !b {
            shown.set(0);
            return;
        }
        crate::util::after(350, move || if seq.get_value() == g { shown.set(1) });
        crate::util::after(5000, move || if seq.get_value() == g { shown.set(2) });
    });
    view! {
        <div class="loading-bar" class:on=move || { shown.get() > 0 } aria-hidden="true"></div>
        <Show when=move || { shown.get() > 0 }>
            <div class="loading-pill" role="status" aria-live="polite">
                <span class="spinner"></span>
                {move || if shown.get() == 2 { "Still loading — the connection is slow…" } else { "Loading…" }}
            </div>
        </Show>
    }
}

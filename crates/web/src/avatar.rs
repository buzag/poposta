//! Your own profile picture: pick a file or take a photo, then drag and zoom
//! it under a round mask. Saved as a 256×256 JPEG; only signed-in colleagues
//! ever see it (it is never put into outgoing mail).

use crate::api;
use crate::state::ctx;
use crate::util::icon;
use leptos::prelude::*;
use leptos::task::spawn_local;
use poposta_api_types::{ActionResult, AvatarUpload};

/// Size of the editing window and of the round crop inside it (px).
const VIEW: f64 = 260.0;
const CIRCLE: f64 = 220.0;
const INSET: f64 = (VIEW - CIRCLE) / 2.0;
const OUT: u32 = 256;

#[component]
pub fn AvatarEditor() -> impl IntoView {
    let ctx = ctx();
    let close = move || ctx.avatar_editor.set(false);
    let me = ctx.me.get_untracked();
    let current = me.as_ref().and_then(|m| m.user.avatar.clone());
    let has_photo = current.is_some();
    // The picture being edited: the saved one to start with (re-crop it), or
    // a freshly picked file.
    let src = RwSignal::new(current);
    let natural = RwSignal::new((0.0f64, 0.0f64));
    let zoom = RwSignal::new(1.0f64);
    let pos = RwSignal::new((0.0f64, 0.0f64));
    let drag = StoredValue::new(None::<(f64, f64, f64, f64)>);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let img = NodeRef::<leptos::html::Img>::new();
    let object_url = StoredValue::new(None::<String>);

    // Scale so the short side fills the circle at zoom 1.
    let scale = move || {
        let (w, h) = natural.get();
        if w <= 0.0 || h <= 0.0 { 1.0 } else { CIRCLE / w.min(h) * zoom.get() }
    };
    let clamp = move |(x, y): (f64, f64)| {
        let (w, h) = natural.get_untracked();
        let s = if w <= 0.0 || h <= 0.0 { 1.0 } else { CIRCLE / w.min(h) * zoom.get_untracked() };
        let mx = (w * s / 2.0 - CIRCLE / 2.0).max(0.0);
        let my = (h * s / 2.0 - CIRCLE / 2.0).max(0.0);
        (x.clamp(-mx, mx), y.clamp(-my, my))
    };
    // Top-left of the drawn image inside the editing window.
    let origin = move || {
        let (w, h) = natural.get();
        let s = scale();
        let (x, y) = pos.get();
        (VIEW / 2.0 - w * s / 2.0 + x, VIEW / 2.0 - h * s / 2.0 + y)
    };
    let set_zoom = move |z: f64| {
        zoom.set(z.clamp(1.0, 4.0));
        pos.set(clamp(pos.get_untracked()));
    };

    let pick = move |ev: leptos::ev::Event| {
        error.set(None);
        #[cfg(feature = "hydrate")]
        {
            use wasm_bindgen::JsCast;
            let Some(input) = ev.target().and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok()) else { return };
            let Some(file) = input.files().and_then(|f| f.get(0)) else { return };
            input.set_value("");
            if !file.type_().starts_with("image/") {
                error.set(Some("Pick an image file".into()));
                return;
            }
            if let Some(old) = object_url.get_value() {
                let _ = web_sys::Url::revoke_object_url(&old);
            }
            match web_sys::Url::create_object_url_with_blob(&file) {
                Ok(url) => {
                    object_url.set_value(Some(url.clone()));
                    natural.set((0.0, 0.0));
                    src.set(Some(url));
                }
                Err(_) => error.set(Some("That file could not be read".into())),
            }
        }
        #[cfg(not(feature = "hydrate"))]
        let _ = ev;
    };
    let loaded = move |_| {
        if let Some(i) = img.get_untracked() {
            natural.set((i.natural_width() as f64, i.natural_height() as f64));
            zoom.set(1.0);
            pos.set((0.0, 0.0));
        }
    };
    let failed = move |_| {
        natural.set((0.0, 0.0));
        src.set(None);
        error.set(Some("That picture could not be opened — try a JPEG or PNG".into()));
    };

    let down = move |ev: leptos::ev::PointerEvent| {
        if src.get_untracked().is_none() {
            return;
        }
        ev.prevent_default();
        #[cfg(feature = "hydrate")]
        {
            use wasm_bindgen::JsCast;
            if let Some(el) = ev.current_target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) {
                let _ = el.set_pointer_capture(ev.pointer_id());
            }
        }
        let (x, y) = pos.get_untracked();
        drag.set_value(Some((ev.client_x() as f64, ev.client_y() as f64, x, y)));
    };
    let moved = move |ev: leptos::ev::PointerEvent| {
        if let Some((sx, sy, x, y)) = drag.get_value() {
            pos.set(clamp((x + ev.client_x() as f64 - sx, y + ev.client_y() as f64 - sy)));
        }
    };
    let up = move |_: leptos::ev::PointerEvent| drag.set_value(None);
    let wheel = move |ev: leptos::ev::WheelEvent| {
        if src.get_untracked().is_none() {
            return;
        }
        ev.prevent_default();
        set_zoom(zoom.get_untracked() * if ev.delta_y() < 0.0 { 1.08 } else { 1.0 / 1.08 });
    };

    let save = move |_| {
        let Some(data_url) = render(img, natural.get_untracked(), scale_untracked(natural, zoom), origin_untracked(natural, zoom, pos)) else {
            error.set(Some("Could not prepare the picture".into()));
            return;
        };
        busy.set(true);
        spawn_local(async move {
            match api::put::<_, ActionResult>("/me/avatar", &AvatarUpload { data_url }).await {
                Ok(r) => {
                    ctx.toast(r.message, None);
                    ctx.refresh_me();
                    ctx.avatar_editor.set(false);
                }
                Err(e) => error.set(Some(e.message)),
            }
            busy.set(false);
        });
    };
    let remove = move |_| {
        busy.set(true);
        spawn_local(async move {
            match api::delete::<ActionResult>("/me/avatar").await {
                Ok(r) => {
                    ctx.toast(r.message, None);
                    ctx.refresh_me();
                    ctx.avatar_editor.set(false);
                }
                Err(e) => error.set(Some(e.message)),
            }
            busy.set(false);
        });
    };
    on_cleanup(move || {
        #[cfg(feature = "hydrate")]
        if let Some(old) = object_url.get_value() {
            let _ = web_sys::Url::revoke_object_url(&old);
        }
        #[cfg(not(feature = "hydrate"))]
        let _ = object_url;
    });

    let initials = me.as_ref().map(|m| m.user.initials.clone()).unwrap_or_default();
    let color = me.as_ref().map(|m| m.user.color.clone()).unwrap_or_default();
    view! {
        <div class="backdrop" on:click=move |_| close()></div>
        <div class="dialog avatar-dialog" role="dialog" aria-modal="true" aria-label="Profile picture"
            on:keydown=move |ev| if ev.key() == "Escape" { close() }>
            <header class="dialog-head">
                <h2>"Profile picture"</h2>
                <button class="icon" aria-label="Close dialog" on:click=move |_| close()><i inner_html=icon("close")></i></button>
            </header>
            <div class="dialog-body">
                <p class="hint">"Shown to your colleagues inside PoPosta only — never in the mail you send."</p>
                <div class="crop" class:empty=move || src.with(|s| s.is_none())
                    on:pointerdown=down on:pointermove=moved on:pointerup=up on:pointercancel=up on:wheel=wheel>
                    {move || match src.get() {
                        Some(s) => view! {
                            <img node_ref=img src=s alt="" draggable="false" on:load=loaded on:error=failed
                                style=move || {
                                    let (w, h) = natural.get();
                                    let k = scale();
                                    let (l, t) = origin();
                                    if w <= 0.0 { "visibility:hidden".to_string() } else {
                                        format!("width:{:.1}px;height:{:.1}px;transform:translate({l:.1}px,{t:.1}px)", w * k, h * k)
                                    }
                                }/>
                        }.into_any(),
                        None => view! { <span class=format!("avatar crop-initials av-{color}")>{initials.clone()}</span> }.into_any(),
                    }}
                    <div class="crop-mask"></div>
                </div>
                <label class="crop-zoom" class:disabled=move || src.with(|s| s.is_none())>
                    <i inner_html=icon("search")></i>
                    <input type="range" min="1" max="4" step="0.01" aria-label="Zoom"
                        prop:value=move || zoom.get().to_string() disabled=move || src.with(|s| s.is_none())
                        on:input=move |ev| set_zoom(event_target_value(&ev).parse().unwrap_or(1.0))/>
                </label>
                <div class="crop-sources">
                    <label class="icon-text file-button">
                        <i inner_html=icon("image")></i>"Choose picture"
                        <input type="file" accept="image/*" hidden=true on:change=pick/>
                    </label>
                    <label class="icon-text file-button">
                        <i inner_html=icon("camera")></i>"Take a photo"
                        <input type="file" accept="image/*" capture="user" hidden=true on:change=pick/>
                    </label>
                </div>
                {move || error.get().map(|e| view! { <p class="form-error">{e}</p> })}
                <div class="dialog-actions">
                    <Show when=move || has_photo>
                        <button class="icon-text danger" type="button" disabled=move || busy.get() on:click=remove>"Remove picture"</button>
                    </Show>
                    <span class="spacer"></span>
                    <button class="icon-text" type="button" on:click=move |_| close()>"Cancel"</button>
                    <button class="primary" type="button" on:click=save
                        disabled=move || busy.get() || natural.with(|n| n.0 <= 0.0)>
                        {move || if busy.get() { "Saving…" } else { "Save" }}
                    </button>
                </div>
            </div>
        </div>
    }
}

fn scale_untracked(natural: RwSignal<(f64, f64)>, zoom: RwSignal<f64>) -> f64 {
    let (w, h) = natural.get_untracked();
    if w <= 0.0 || h <= 0.0 { 1.0 } else { CIRCLE / w.min(h) * zoom.get_untracked() }
}

fn origin_untracked(natural: RwSignal<(f64, f64)>, zoom: RwSignal<f64>, pos: RwSignal<(f64, f64)>) -> (f64, f64) {
    let (w, h) = natural.get_untracked();
    let s = scale_untracked(natural, zoom);
    let (x, y) = pos.get_untracked();
    (VIEW / 2.0 - w * s / 2.0 + x, VIEW / 2.0 - h * s / 2.0 + y)
}

/// Draws what is inside the circle onto a square canvas → JPEG data URL.
fn render(img: NodeRef<leptos::html::Img>, natural: (f64, f64), s: f64, (left, top): (f64, f64)) -> Option<String> {
    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::JsCast;
        let img = img.get_untracked()?;
        if natural.0 <= 0.0 {
            return None;
        }
        let doc = web_sys::window()?.document()?;
        let canvas = doc.create_element("canvas").ok()?.dyn_into::<web_sys::HtmlCanvasElement>().ok()?;
        canvas.set_width(OUT);
        canvas.set_height(OUT);
        let g = canvas.get_context("2d").ok()??.dyn_into::<web_sys::CanvasRenderingContext2d>().ok()?;
        g.set_image_smoothing_enabled(true);
        // JPEG has no transparency: paint white under see-through PNGs.
        g.set_fill_style_str("#fff");
        g.fill_rect(0.0, 0.0, OUT as f64, OUT as f64);
        let (sx, sy, side) = ((INSET - left) / s, (INSET - top) / s, CIRCLE / s);
        g.draw_image_with_html_image_element_and_sw_and_sh_and_dx_and_dy_and_dw_and_dh(&img, sx, sy, side, side, 0.0, 0.0, OUT as f64, OUT as f64)
            .ok()?;
        canvas.to_data_url_with_type("image/jpeg").ok()
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = (img, natural, s, left, top);
        None
    }
}

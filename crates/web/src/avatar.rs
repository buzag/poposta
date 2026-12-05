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

#[cfg(feature = "hydrate")]
type Stream = web_sys::MediaStream;
#[cfg(not(feature = "hydrate"))]
type Stream = ();

/// An object URL for an image file dropped somewhere (None if the drop
/// held no image). The editor revokes it when done.
pub fn dropped_image(ev: &leptos::ev::DragEvent) -> Option<String> {
    #[cfg(feature = "hydrate")]
    {
        let file = ev.data_transfer()?.files()?.get(0)?;
        if !file.type_().starts_with("image/") {
            return None;
        }
        web_sys::Url::create_object_url_with_blob(&file).ok()
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = ev;
        None
    }
}

/// True while a drag carries files (so a drop target can light up).
pub fn dragging_files(ev: &leptos::ev::DragEvent) -> bool {
    #[cfg(feature = "hydrate")]
    {
        ev.data_transfer().map(|d| d.types().includes(&wasm_bindgen::JsValue::from_str("Files"), 0)).unwrap_or(false)
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = ev;
        false
    }
}

#[component]
pub fn AvatarEditor() -> impl IntoView {
    let ctx = ctx();
    let close = move || ctx.avatar_editor.set(false);
    let me = ctx.me.get_untracked();
    let current = me.as_ref().and_then(|m| m.user.avatar.clone());
    let has_photo = current.is_some();
    // A picture dropped on your avatar opened this editor.
    let dropped = ctx.avatar_drop.get_untracked();
    if dropped.is_some() {
        ctx.avatar_drop.set(None);
    }
    // The picture being edited: the saved one to start with (re-crop it), or
    // a freshly picked, dropped or captured one.
    let src = RwSignal::new(dropped.clone().or(current));
    let natural = RwSignal::new((0.0f64, 0.0f64));
    let zoom = RwSignal::new(1.0f64);
    let pos = RwSignal::new((0.0f64, 0.0f64));
    let drag = StoredValue::new(None::<(f64, f64, f64, f64)>);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let img = NodeRef::<leptos::html::Img>::new();
    let object_url = StoredValue::new(dropped);
    let over = RwSignal::new(false);
    let camera_on = RwSignal::new(false);
    let stream = StoredValue::new_local(None::<Stream>);
    let video = NodeRef::<leptos::html::Video>::new();
    let capture_input = NodeRef::<leptos::html::Input>::new();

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

    // Show a new picture (an object URL or a data URL) for cropping.
    let show = move |url: String| {
        error.set(None);
        #[cfg(feature = "hydrate")]
        if let Some(old) = object_url.get_value() {
            let _ = web_sys::Url::revoke_object_url(&old);
        }
        object_url.set_value(url.starts_with("blob:").then(|| url.clone()));
        natural.set((0.0, 0.0));
        src.set(Some(url));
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
            match web_sys::Url::create_object_url_with_blob(&file) {
                Ok(url) => show(url),
                Err(_) => error.set(Some("That file could not be read".into())),
            }
        }
        #[cfg(not(feature = "hydrate"))]
        let _ = ev;
    };
    let drop = move |ev: leptos::ev::DragEvent| {
        ev.prevent_default();
        over.set(false);
        match dropped_image(&ev) {
            Some(url) => {
                stop_stream(stream);
                camera_on.set(false);
                show(url)
            }
            None => error.set(Some("Drop an image file (JPEG, PNG, …)".into())),
        }
    };

    // Take a photo: the live camera where the browser allows it (https or
    // localhost); phones without that get their camera app via the file
    // input; elsewhere say why.
    let start_camera = move |_| {
        error.set(None);
        #[cfg(feature = "hydrate")]
        {
            use wasm_bindgen::JsCast;
            let Some(win) = web_sys::window() else { return };
            let devices = if win.is_secure_context() { win.navigator().media_devices().ok() } else { None };
            let Some(devices) = devices else {
                let coarse = win.match_media("(pointer: coarse)").ok().flatten().map(|m| m.matches()).unwrap_or(false);
                if coarse {
                    if let Some(i) = capture_input.get_untracked() {
                        i.click();
                    }
                } else {
                    error.set(Some("Browsers only allow the camera on secure (https://) addresses, and PoPosta is open over http:// here. Choose or drop a picture instead.".into()));
                }
                return;
            };
            let c = web_sys::MediaStreamConstraints::new();
            c.set_video(&wasm_bindgen::JsValue::TRUE);
            c.set_audio(&wasm_bindgen::JsValue::FALSE);
            let Ok(promise) = devices.get_user_media_with_constraints(&c) else {
                error.set(Some("This browser cannot open the camera".into()));
                return;
            };
            spawn_local(async move {
                match wasm_bindgen_futures::JsFuture::from(promise).await {
                    Ok(s) => {
                        stream.set_value(Some(s.unchecked_into::<web_sys::MediaStream>()));
                        camera_on.set(true);
                    }
                    Err(_) => error.set(Some("The camera could not be opened — allow camera access for this site, or choose a picture".into())),
                }
            });
        }
    };
    // Attach the stream once the <video> is on screen.
    Effect::new(move |_| {
        #[cfg(feature = "hydrate")]
        if let (Some(v), Some(s)) = (video.get(), stream.get_value()) {
            let _ = v.set_attribute("playsinline", "");
            v.set_muted(true);
            v.set_src_object(Some(&s));
            let _ = v.play();
        }
        #[cfg(not(feature = "hydrate"))]
        let _ = video.get();
    });
    let stop_camera = move |_| {
        stop_stream(stream);
        camera_on.set(false);
    };
    let snap = move |_| {
        if let Some(url) = snapshot(video) {
            stop_stream(stream);
            camera_on.set(false);
            show(url);
        } else {
            error.set(Some("The camera is not ready yet — try again in a moment".into()));
        }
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
        stop_stream(stream);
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
                <div class="crop" class:empty=move || src.with(|s| s.is_none()) class:over=move || over.get()
                    class:camera=move || camera_on.get()
                    on:pointerdown=down on:pointermove=moved on:pointerup=up on:pointercancel=up on:wheel=wheel
                    on:dragover=move |ev| { ev.prevent_default(); over.set(true); }
                    on:dragleave=move |_| over.set(false) on:drop=drop>
                    {move || camera_on.get().then(|| view! { <video node_ref=video class="crop-video"></video> })}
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
                    <span class="crop-drop">{move || if over.get() { "Drop to use this picture" } else { "Drag to move · drop a picture here" }}</span>
                </div>
                <label class="crop-zoom" class:disabled=move || src.with(|s| s.is_none())>
                    <i inner_html=icon("search")></i>
                    <input type="range" min="1" max="4" step="0.01" aria-label="Zoom"
                        prop:value=move || zoom.get().to_string() disabled=move || src.with(|s| s.is_none())
                        on:input=move |ev| set_zoom(event_target_value(&ev).parse().unwrap_or(1.0))/>
                </label>
                <div class="crop-sources">
                    <Show when=move || camera_on.get() fallback=move || view! {
                        <label class="icon-text file-button">
                            <i inner_html=icon("image")></i>"Choose picture"
                            <input type="file" accept="image/*" hidden=true on:change=pick/>
                        </label>
                        <button class="icon-text file-button" type="button" on:click=start_camera>
                            <i inner_html=icon("camera")></i>"Take a photo"
                        </button>
                    }>
                        <button class="icon-text file-button" type="button" on:click=stop_camera>"Cancel"</button>
                        <button class="primary" type="button" on:click=snap><i inner_html=icon("camera")></i>"Capture"</button>
                    </Show>
                    <input type="file" accept="image/*" capture="user" hidden=true node_ref=capture_input on:change=pick/>
                </div>
                {move || error.get().map(|e| view! { <p class="form-error">{e}</p> })}
                <div class="dialog-actions">
                    <Show when=move || has_photo>
                        <button class="icon-text danger" type="button" disabled=move || busy.get() on:click=remove>"Remove picture"</button>
                    </Show>
                    <span class="spacer"></span>
                    <button class="icon-text" type="button" on:click=move |_| close()>"Cancel"</button>
                    <button class="primary" type="button" on:click=save
                        disabled=move || busy.get() || camera_on.get() || natural.with(|n| n.0 <= 0.0)>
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

fn stop_stream(stream: StoredValue<Option<Stream>, LocalStorage>) {
    #[cfg(feature = "hydrate")]
    if let Some(s) = stream.get_value() {
        use wasm_bindgen::JsCast;
        for t in s.get_tracks().iter() {
            t.unchecked_into::<web_sys::MediaStreamTrack>().stop();
        }
        stream.set_value(None);
    }
    #[cfg(not(feature = "hydrate"))]
    let _ = stream;
}

/// The current camera frame, mirrored like the preview, as a JPEG data URL.
fn snapshot(video: NodeRef<leptos::html::Video>) -> Option<String> {
    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::JsCast;
        let v = video.get_untracked()?;
        let (w, h) = (v.video_width(), v.video_height());
        if w == 0 || h == 0 {
            return None;
        }
        let doc = web_sys::window()?.document()?;
        let canvas = doc.create_element("canvas").ok()?.dyn_into::<web_sys::HtmlCanvasElement>().ok()?;
        canvas.set_width(w);
        canvas.set_height(h);
        let g = canvas.get_context("2d").ok()??.dyn_into::<web_sys::CanvasRenderingContext2d>().ok()?;
        g.translate(w as f64, 0.0).ok()?;
        g.scale(-1.0, 1.0).ok()?;
        g.draw_image_with_html_video_element(&v, 0.0, 0.0).ok()?;
        canvas.to_data_url_with_type("image/jpeg").ok()
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = video;
        None
    }
}

//! Notifications settings (account menu → Notifications): turn push on for
//! this device, how to install the app on iPhone and Android, what to be
//! notified about per mailbox, and the devices that get notifications.

use crate::api;
use crate::state::ctx;
use crate::util::icon;
use leptos::prelude::*;
use leptos::task::spawn_local;
use poposta_api_types::{ActionResult, NotifySettings, NotifyUpdate};
use serde::Deserialize;

/// What this browser can do (from /pwa.js).
#[derive(Clone, Debug, Default, Deserialize)]
struct DeviceState {
    supported: bool,
    secure: bool,
    ios: bool,
    standalone: bool,
    permission: String,
    endpoint: Option<String>,
    #[allow(dead_code)]
    device: String,
}

#[cfg(feature = "hydrate")]
mod js {
    use wasm_bindgen::JsCast;

    fn message(v: wasm_bindgen::JsValue) -> String {
        js_sys::Reflect::get(&v, &"message".into())
            .ok()
            .and_then(|m| m.as_string())
            .or_else(|| v.as_string())
            .unwrap_or_else(|| "Something went wrong".into())
    }

    /// Calls window.popostaPush.<method>(arg) now and returns its promise.
    /// Called straight from a tap, so iOS lets it ask for permission.
    pub fn call(method: &str, arg: Option<&str>) -> Result<js_sys::Promise, String> {
        let w = web_sys::window().ok_or("No window")?;
        let obj = js_sys::Reflect::get(&w, &"popostaPush".into()).map_err(message)?;
        if obj.is_undefined() {
            return Err("The page is still loading. Try again in a moment.".into());
        }
        let f: js_sys::Function = js_sys::Reflect::get(&obj, &method.into()).map_err(message)?.dyn_into().map_err(|_| "Not available here".to_string())?;
        let r = match arg {
            Some(a) => f.call1(&obj, &a.into()),
            None => f.call0(&obj),
        }
        .map_err(message)?;
        r.dyn_into::<js_sys::Promise>().map_err(|_| "Not available here".to_string())
    }

    pub async fn wait(p: js_sys::Promise) -> Result<String, String> {
        wasm_bindgen_futures::JsFuture::from(p).await.map(|v| v.as_string().unwrap_or_default()).map_err(message)
    }
}

const MODES: &[(&str, &str)] = &[
    ("all", "Every new message"),
    ("new", "New conversations only"),
    ("mine", "Conversations assigned to me"),
    ("off", "Nothing"),
];

#[component]
pub fn NotificationsPanel() -> impl IntoView {
    let ctx = ctx();
    let settings = RwSignal::new(None::<NotifySettings>);
    let device = RwSignal::new(None::<DeviceState>);
    let reload = RwSignal::new(0u64);
    let busy = RwSignal::new(false);
    let problem = RwSignal::new(None::<String>);
    let dirty = RwSignal::new(false);
    Effect::new(move |_| {
        let _ = reload.get();
        spawn_local(async move {
            match api::get::<NotifySettings>("/me/notifications").await {
                Ok(s) => settings.set(Some(s)),
                Err(e) => ctx.error(&e),
            }
            #[cfg(feature = "hydrate")]
            {
                let st = match js::call("state", None) {
                    Ok(p) => js::wait(p).await.ok().and_then(|j| serde_json::from_str::<DeviceState>(&j).ok()),
                    Err(_) => None,
                };
                device.set(Some(st.unwrap_or_default()));
            }
        });
    });
    // On for this device: its subscription is one of the user's devices.
    let this_on = move || {
        let ep = device.with(|d| d.as_ref().and_then(|d| d.endpoint.clone()));
        settings.with(|s| s.as_ref().zip(ep.as_ref()).is_some_and(|(s, ep)| s.devices.iter().any(|d| &d.endpoint == ep)))
    };
    let turn_on = move |_| {
        problem.set(None);
        let Some(key) = settings.with_untracked(|s| s.as_ref().map(|s| s.public_key.clone())) else { return };
        #[cfg(feature = "hydrate")]
        {
            let promise = match js::call("subscribe", Some(&key)) {
                Ok(p) => p,
                Err(e) => {
                    problem.set(Some(e));
                    return;
                }
            };
            busy.set(true);
            spawn_local(async move {
                let r = js::wait(promise).await;
                let sub = r.and_then(|j| serde_json::from_str::<poposta_api_types::PushSubscribe>(&j).map_err(|e| e.to_string()));
                match sub {
                    Ok(sub) => match api::post::<_, ActionResult>("/me/push", &sub).await {
                        Ok(r) => ctx.toast(r.message, None),
                        Err(e) => problem.set(Some(e.message)),
                    },
                    Err(e) => problem.set(Some(e)),
                }
                busy.set(false);
                reload.update(|n| *n += 1);
            });
        }
        #[cfg(not(feature = "hydrate"))]
        let _ = key;
    };
    let turn_off_here = move |_| {
        let ep = device.with_untracked(|d| d.as_ref().and_then(|d| d.endpoint.clone()));
        let id = settings.with_untracked(|s| s.as_ref().and_then(|s| s.devices.iter().find(|d| Some(&d.endpoint) == ep.as_ref()).map(|d| d.id.clone())));
        #[cfg(feature = "hydrate")]
        let promise = js::call("unsubscribe", None).ok();
        busy.set(true);
        spawn_local(async move {
            #[cfg(feature = "hydrate")]
            if let Some(p) = promise {
                let _ = js::wait(p).await;
            }
            if let Some(id) = id {
                match api::delete::<ActionResult>(&format!("/me/push/{id}")).await {
                    Ok(r) => ctx.toast(r.message, None),
                    Err(e) => ctx.error(&e),
                }
            }
            busy.set(false);
            reload.update(|n| *n += 1);
        });
    };
    let remove = move |id: String| {
        spawn_local(async move {
            match api::delete::<ActionResult>(&format!("/me/push/{id}")).await {
                Ok(r) => ctx.toast(r.message, None),
                Err(e) => ctx.error(&e),
            }
            reload.update(|n| *n += 1);
        });
    };
    let test = move |_| {
        busy.set(true);
        spawn_local(async move {
            match api::post::<_, ActionResult>("/me/push/test", &()).await {
                Ok(r) => ctx.toast(r.message, None),
                Err(e) => ctx.error(&e),
            }
            busy.set(false);
            reload.update(|n| *n += 1);
        });
    };
    let save = move |_| {
        let Some(s) = settings.get_untracked() else { return };
        let body = NotifyUpdate { show_preview: s.show_preview, mailboxes: s.mailboxes.clone() };
        busy.set(true);
        spawn_local(async move {
            match api::put::<_, ActionResult>("/me/notifications", &body).await {
                Ok(r) => {
                    ctx.toast(r.message, None);
                    dirty.set(false);
                }
                Err(e) => ctx.error(&e),
            }
            busy.set(false);
        });
    };
    let set_box = move |i: usize, f: Box<dyn Fn(&mut poposta_api_types::NotifyMailbox)>| {
        settings.update(|s| {
            if let Some(m) = s.as_mut().and_then(|s| s.mailboxes.get_mut(i)) {
                f(m);
            }
        });
        dirty.set(true);
    };
    view! {
        <div class="notify">
            {move || settings.get().map(|s| {
                let d = device.get().unwrap_or_default();
                let here = if !s.push_available {
                    view! { <p class="warning-text">"Notifications need PoPosta on an https:// address. Ask your PoPosta administrator."</p> }.into_any()
                } else if d.ios && !d.standalone {
                    view! {
                        <div class="notify-install">
                            <p><b>"On iPhone and iPad, notifications work in the installed app:"</b></p>
                            <ol>
                                <li>"Tap the Share button "<span class="share-glyph" aria-hidden="true">"⎋"</span>" in Safari."</li>
                                <li>"Choose "<b>"Add to Home Screen"</b>", then "<b>"Add"</b>"."</li>
                                <li>"Open PoPosta from the Home Screen, sign in, and turn notifications on here."</li>
                            </ol>
                            <p class="muted small">"Needs iOS 16.4 or later."</p>
                        </div>
                    }.into_any()
                } else if !d.supported {
                    let why = if !d.secure { "This page isn't on a secure (https) address, so the browser won't show notifications." } else { "This browser can't show notifications." };
                    view! { <p class="muted">{why}</p> }.into_any()
                } else if this_on() {
                    view! {
                        <p class="ok-text"><i inner_html=icon("check")></i>" Notifications are on for this device."</p>
                        <div class="notify-actions">
                            <button class="icon-text" disabled=move || busy.get() on:click=test><i inner_html=icon("bell")></i>"Send a test"</button>
                            <button class="link" disabled=move || busy.get() on:click=turn_off_here>"Turn off on this device"</button>
                        </div>
                    }.into_any()
                } else {
                    let denied = d.permission == "denied";
                    view! {
                        <p>"Get a notification on this device when new mail arrives."</p>
                        <div class="notify-actions">
                            <button class="primary" disabled=move || busy.get() on:click=turn_on><i inner_html=icon("bell")></i>"Turn on notifications"</button>
                        </div>
                        {denied.then(|| view! { <p class="warning-text small">"Notifications are blocked for PoPosta. Allow them in the browser's site settings (or the phone's Settings → Notifications), then try again."</p> })}
                        {(!d.standalone && !d.ios).then(|| view! {
                            <p class="muted small">"On Android you can also install PoPosta as an app: browser menu → "<b>"Install app"</b>" or "<b>"Add to Home screen"</b>"."</p>
                        })}
                    }.into_any()
                };
                let devices = s.devices.clone();
                let mine = d.endpoint.clone();
                view! {
                    <section class="notify-section">
                        <h3>"This device"</h3>
                        {here}
                        {move || problem.get().map(|p| view! { <p class="warning-text small">{p}</p> })}
                    </section>
                    <section class="notify-section">
                        <h3>"Notify me about"</h3>
                        {if s.mailboxes.is_empty() {
                            view! { <p class="muted">"You are not in any mailbox yet."</p> }.into_any()
                        } else {
                            view! {
                                <div class="notify-boxes">
                                    {s.mailboxes.iter().enumerate().map(|(i, m)| {
                                        let label = if m.name.is_empty() { m.address.clone() } else { format!("{} ({})", m.name, m.address) };
                                        let off = move || settings.with(|s| s.as_ref().and_then(|s| s.mailboxes.get(i)).is_some_and(|m| m.mode == "off"));
                                        view! {
                                            <div class="notify-box">
                                                <label class="notify-box-head"><span>{label}</span>
                                                    <select prop:value=move || settings.with(|s| s.as_ref().and_then(|s| s.mailboxes.get(i)).map(|m| m.mode.clone()).unwrap_or_default())
                                                        on:change=move |ev| { let v = event_target_value(&ev); set_box(i, Box::new(move |m| m.mode = v.clone())); }>
                                                        {MODES.iter().map(|(v, l)| view! { <option value=*v>{*l}</option> }).collect_view()}
                                                    </select>
                                                </label>
                                                <Show when=move || !off()>
                                                    <label class="check-inline"><input type="checkbox"
                                                        prop:checked=move || settings.with(|s| s.as_ref().and_then(|s| s.mailboxes.get(i)).is_some_and(|m| m.people_only))
                                                        on:change=move |ev| { let v = event_target_checked(&ev); set_box(i, Box::new(move |m| m.people_only = v)); }/>
                                                        "Only mail from people (not newsletters, notifications or bounces)"</label>
                                                    <label class="check-inline"><input type="checkbox"
                                                        prop:checked=move || settings.with(|s| s.as_ref().and_then(|s| s.mailboxes.get(i)).is_some_and(|m| m.work_hours_only))
                                                        on:change=move |ev| { let v = event_target_checked(&ev); set_box(i, Box::new(move |m| m.work_hours_only = v)); }/>
                                                        "Only during working hours"</label>
                                                </Show>
                                            </div>
                                        }
                                    }).collect_view()}
                                </div>
                            }.into_any()
                        }}
                        <label class="check-inline"><input type="checkbox" prop:checked=move || settings.with(|s| s.as_ref().is_some_and(|s| s.show_preview))
                            on:change=move |ev| { let v = event_target_checked(&ev); settings.update(|s| if let Some(s) = s.as_mut() { s.show_preview = v; }); dirty.set(true); }/>
                            "Show the sender and subject (otherwise just \"New mail\", for the lock screen)"</label>
                        <div class="notify-actions">
                            <button class="primary" disabled=move || busy.get() || !dirty.get() on:click=save>"Save"</button>
                        </div>
                    </section>
                    {(!devices.is_empty()).then(|| view! {
                        <section class="notify-section">
                            <h3>"Devices with notifications"</h3>
                            <ul class="notify-devices">
                                {devices.into_iter().map(|dev| {
                                    let id = dev.id.clone();
                                    let is_here = mine.as_deref() == Some(dev.endpoint.as_str());
                                    view! {
                                        <li>
                                            <span><b>{if dev.device.is_empty() { "Device".to_string() } else { dev.device.clone() }}</b>
                                                {is_here.then_some(" · this device")}
                                                {dev.last_error.clone().map(|e| view! { <small class="warning-text">{format!("Last try failed: {e}")}</small> })}
                                            </span>
                                            <button class="link small" on:click=move |_| remove(id.clone())>"Remove"</button>
                                        </li>
                                    }
                                }).collect_view()}
                            </ul>
                        </section>
                    })}
                }
            })}
        </div>
    }
}

//! Modal dialogs: new / edit label, custom signature, keyboard shortcuts.

use crate::api;
use crate::state::{ctx, label_style, Dialog};
use crate::util::icon;
use leptos::prelude::*;
use leptos::task::spawn_local;
use poposta_api_types::*;
use poposta_core::signature;

#[component]
pub fn Dialogs() -> impl IntoView {
    let ctx = ctx();
    view! {
        <ConfirmHost/>
        {move || ctx.dialog.get().map(|d| {
            let (title, body) = match d {
                Dialog::NewLabel(inbox) => ("Create label", view! { <NewLabel inbox/> }.into_any()),
                Dialog::EditLabel(inbox, label) => ("Edit label", view! { <EditLabel inbox label/> }.into_any()),
                Dialog::Signature(inbox) => ("Your custom signature", view! { <SignatureDialog inbox/> }.into_any()),
                Dialog::Shortcuts => ("Keyboard shortcuts", view! { <Shortcuts/> }.into_any()),
                Dialog::Notifications => ("Notifications", view! { <crate::notify::NotificationsPanel/> }.into_any()),
            };
            view! {
                <div class="backdrop" on:click=move |_| ctx.dialog.set(None)></div>
                <div class="dialog" role="dialog" aria-modal="true" aria-label=title>
                    <header class="dialog-head">
                        <h2>{title}</h2>
                        <button class="icon" aria-label="Close dialog" on:click=move |_| ctx.dialog.set(None)><i inner_html=icon("close")></i></button>
                    </header>
                    <div class="dialog-body">{body}</div>
                </div>
            }
        })}
    }
}

/// The in-app confirmation modal behind `ctx.ask(…)`.
#[component]
pub fn ConfirmHost() -> impl IntoView {
    let ctx = ctx();
    let close = move || ctx.confirm.set(None);
    view! {
        {move || ctx.confirm.get().map(|req| {
            let yes = req.on_yes;
            let button = NodeRef::<leptos::html::Button>::new();
            Effect::new(move |_| {
                if let Some(b) = button.get() {
                    let _ = b.focus();
                }
            });
            view! {
                <div class="backdrop confirm-backdrop" on:click=move |_| close()></div>
                <div class="dialog confirm-dialog" role="alertdialog" aria-modal="true" aria-label=req.title.clone()
                    on:keydown=move |ev| if ev.key() == "Escape" { close() }>
                    <div class="dialog-body">
                        <h2>{req.title.clone()}</h2>
                        <p>{req.message.clone()}</p>
                        <div class="dialog-actions confirm-actions">
                            <button class="icon-text" type="button" on:click=move |_| close()>"Cancel"</button>
                            <button class="primary danger-fill" type="button" node_ref=button on:click=move |_| {
                                close();
                                yes.try_with_value(|f| if let Some(f) = f { f() });
                            }>{req.action.clone()}</button>
                        </div>
                    </div>
                </div>
            }
        })}
    }
}

fn color_picker(color: RwSignal<i32>) -> impl IntoView {
    view! {
        <div class="swatches">
            {(0..4).map(|c| view! {
                <button type="button" class="swatch tag" class:on=move || color.get() == c style=label_style(c) on:click=move |_| color.set(c)>
                    {["Teal", "Violet", "Amber", "Blue"][c as usize]}
                </button>
            }).collect_view()}
        </div>
    }
}

#[component]
fn NewLabel(inbox: String) -> impl IntoView {
    let ctx = ctx();
    let name = RwSignal::new(String::new());
    let color = RwSignal::new(0i32);
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let inbox = inbox.clone();
        let req = LabelInput { name: name.get_untracked(), color: color.get_untracked() };
        spawn_local(async move {
            match api::post::<_, LabelInfo>(&format!("/inboxes/{}/labels", api::enc(&inbox)), &req).await {
                Ok(l) => {
                    ctx.toast(format!("Label “{}” created", l.name), None);
                    ctx.dialog.set(None);
                    ctx.refresh_me();
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    view! {
        <form on:submit=submit>
            <label>"Label name"<input maxlength="60" required=true autofocus=true prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev))/></label>
            <label>"Colour"{color_picker(color)}</label>
            <p class="hint">"Mail sent to a plus address such as "<code>"inbox+name@"</code>" gets this label automatically when the names match."</p>
            <div class="dialog-actions"><button class="primary" type="submit">"Create label"</button></div>
        </form>
    }
}

#[component]
fn EditLabel(inbox: String, label: String) -> impl IntoView {
    let ctx = ctx();
    let info = ctx.inbox(&inbox).and_then(|i| i.labels.into_iter().find(|l| l.id == label));
    let name = RwSignal::new(info.as_ref().map(|l| l.name.clone()).unwrap_or_default());
    let color = RwSignal::new(info.as_ref().map(|l| l.color).unwrap_or(0));
    let ids = StoredValue::new((inbox, label));
    let save = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let (inbox, label) = ids.get_value();
        let req = LabelInput { name: name.get_untracked(), color: color.get_untracked() };
        spawn_local(async move {
            match api::put::<_, ActionResult>(&format!("/inboxes/{}/labels/{}", api::enc(&inbox), api::enc(&label)), &req).await {
                Ok(r) => {
                    ctx.toast(r.message, None);
                    ctx.dialog.set(None);
                    ctx.refresh_me();
                    ctx.bump_mail();
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    let remove = move |_| {
        let name = name.get_untracked();
        ctx.ask(format!("Delete label “{name}”?"), "Conversations keep their mail; only the label is removed.", "Delete label", move || {
        let (inbox, label) = ids.get_value();
        spawn_local(async move {
            match api::delete::<ActionResult>(&format!("/inboxes/{}/labels/{}", api::enc(&inbox), api::enc(&label))).await {
                Ok(r) => {
                    ctx.toast(r.message, None);
                    ctx.dialog.set(None);
                    ctx.refresh_me();
                    ctx.bump_mail();
                }
                Err(e) => ctx.error(&e),
            }
        });
        });
    };
    view! {
        <form on:submit=save>
            <label>"Label name"<input maxlength="60" required=true prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev))/></label>
            <label>"Colour"{color_picker(color)}</label>
            <div class="dialog-actions">
                <button class="primary" type="submit">"Save"</button>
                <button class="icon-text danger push-right" type="button" on:click=remove><i inner_html=icon("trash")></i>"Delete label"</button>
            </div>
        </form>
    }
}

/// The placeholders a signature can use.
#[component]
pub fn PlaceholderHelp(target: NodeRef<leptos::html::Textarea>, value: RwSignal<String>) -> impl IntoView {
    view! {
        <div class="placeholders">
            <small>"Placeholders, filled in when a message is written. Click one to insert it at the cursor (hover for details):"</small>
            <div class="chips">
                {signature::PLACEHOLDERS.iter().map(|(p, d)| view! {
                    <button type="button" class="chip" data-tip=*d
                        on:mousedown=|ev| ev.prevent_default()
                        on:click=move |_| insert_at_cursor(target, value, p)><code>{*p}</code></button>
                }).collect_view()}
            </div>
        </div>
    }
}

/// Byte offset of the `units`-th UTF-16 code unit (what the browser counts in).
fn utf16_to_byte(s: &str, units: u32) -> usize {
    let mut n = 0u32;
    for (i, c) in s.char_indices() {
        if n >= units {
            return i;
        }
        n += c.len_utf16() as u32;
    }
    s.len()
}

/// Puts `text` where the textarea's cursor is (replacing a selection), or at
/// the end, and leaves the cursor right after it.
fn insert_at_cursor(target: NodeRef<leptos::html::Textarea>, value: RwSignal<String>, text: &str) {
    #[cfg(feature = "hydrate")]
    {
        let current = value.get_untracked();
        let Some(el) = target.get_untracked() else {
            value.set(current + text);
            return;
        };
        let len = current.encode_utf16().count() as u32;
        let start = el.selection_start().ok().flatten().unwrap_or(len).min(len);
        let end = el.selection_end().ok().flatten().unwrap_or(start).clamp(start, len);
        let (a, b) = (utf16_to_byte(&current, start), utf16_to_byte(&current, end));
        let next = format!("{}{}{}", &current[..a], text, &current[b..]);
        el.set_value(&next);
        value.set(next);
        let caret = start + text.encode_utf16().count() as u32;
        let _ = el.focus();
        let _ = el.set_selection_range(caret, caret);
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = (target, utf16_to_byte as fn(&str, u32) -> usize);
        value.update(|v| v.push_str(text));
    }
}

/// Renders a signature template the way it will appear for this user.
pub fn preview(template: &str, inbox: &InboxInfo, me: &Me) -> String {
    signature::render(
        template,
        &signature::SignatureContext { name: &me.user.name, email: &me.user.email, inbox: &inbox.display_name, address: &inbox.address },
    )
}

#[component]
fn SignatureDialog(inbox: String) -> impl IntoView {
    let ctx = ctx();
    let body = RwSignal::new(String::new());
    let sig_area = NodeRef::<leptos::html::Textarea>::new();
    let loaded = RwSignal::new(false);
    let inbox_ref = StoredValue::new(inbox);
    Effect::new(move |_| {
        let inbox = inbox_ref.get_value();
        spawn_local(async move {
            if let Ok(s) = api::get::<SignatureSettings>(&format!("/inboxes/{}/signature", api::enc(&inbox))).await {
                // Start from the mailbox signature if there is no custom one yet.
                body.set(if s.custom.trim().is_empty() { s.mailbox } else { s.custom });
                loaded.set(true);
            }
        });
    });
    let save = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let inbox = inbox_ref.get_value();
        let req = MySignatureUpdate { use_custom: true, custom: Some(body.get_untracked()) };
        spawn_local(async move {
            match api::put::<_, ActionResult>(&format!("/inboxes/{}/signature/mine", api::enc(&inbox)), &req).await {
                Ok(_) => {
                    ctx.toast("Custom signature saved and in use", None);
                    ctx.dialog.set(None);
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    let mailbox_name = move || ctx.inbox(&inbox_ref.get_value()).map(|i| i.display_name).unwrap_or_default();
    view! {
        <form class="sig-form" on:submit=save>
            <p class="hint">{move || format!("Used instead of the {} signature when you start a new message there. You can still edit it in each message.", mailbox_name())}</p>
            <textarea node_ref=sig_area prop:value=move || body.get() on:input=move |ev| body.set(event_target_value(&ev)) prop:disabled=move || !loaded.get()
                placeholder="Best regards,\n{{name}}"></textarea>
            <PlaceholderHelp target=sig_area value=body/>
            <div class="sig-preview-box">
                <small>"Preview"</small>
                <pre>{move || match (ctx.me.get(), ctx.inbox(&inbox_ref.get_value())) {
                    (Some(me), Some(inbox)) => preview(&body.get(), &inbox, &me),
                    _ => String::new(),
                }}</pre>
            </div>
            <div class="dialog-actions">
                <button class="primary" type="submit">"Save and use"</button>
                <button class="icon-text" type="button" on:click=move |_| ctx.dialog.set(None)>"Cancel"</button>
            </div>
        </form>
    }
}

#[component]
fn Shortcuts() -> impl IntoView {
    let rows = [
        ("j / k", "Next / previous conversation"),
        ("o or Enter", "Open conversation"),
        ("u or Esc", "Back to the list"),
        ("e", "Archive"),
        ("r", "Reply all"),
        ("Shift + r", "Reply to sender"),
        ("f", "Forward"),
        ("c", "Compose"),
        ("/", "Search"),
        ("Shift + i / Shift + u", "Mark read / unread"),
        ("s", "Star"),
        ("#", "Move to Trash"),
        ("x", "Select conversation"),
        ("Ctrl/Cmd + Enter", "Send"),
        ("Ctrl/Cmd + Shift + Enter", "Send and archive"),
    ];
    view! {
        <table class="shortcuts">
            {rows.into_iter().map(|(k, d)| view! { <tr><td><kbd>{k}</kbd></td><td>{d}</td></tr> }).collect_view()}
        </table>
    }
}

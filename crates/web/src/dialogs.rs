//! Modal dialogs: inbox switcher, new label, inbox settings (signatures),
//! keyboard shortcuts.

use crate::api;
use crate::state::{ctx, label_style, Dialog};
use crate::util::icon;
use leptos::prelude::*;
use leptos::task::spawn_local;
use poposta_api_types::*;

#[component]
pub fn Dialogs() -> impl IntoView {
    let ctx = ctx();
    view! {
        {move || ctx.dialog.get().map(|d| {
            let (title, body) = match d {
                Dialog::NewLabel(inbox) => ("Create label", view! { <NewLabel inbox/> }.into_any()),
                Dialog::Settings(inbox) => ("Settings", view! { <PersonalSettings inbox/> }.into_any()),
                Dialog::Shortcuts => ("Keyboard shortcuts", view! { <Shortcuts/> }.into_any()),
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
            <label>"Colour"
                <div class="swatches">
                    {(0..4).map(|c| view! {
                        <button type="button" class="swatch tag" class:on=move || color.get() == c style=label_style(c) on:click=move |_| color.set(c)>
                            {["Teal", "Violet", "Amber", "Blue"][c as usize]}
                        </button>
                    }).collect_view()}
                </div>
            </label>
            <p class="hint">"Mail sent to a plus address such as "<code>"inbox+name@"</code>" gets this label automatically when the names match."</p>
            <div class="dialog-actions"><button class="primary" type="submit">"Create label"</button></div>
        </form>
    }
}

#[component]
fn PersonalSettings(inbox: Option<String>) -> impl IntoView {
    let ctx = ctx();
    let first = ctx.me.with_untracked(|m| m.as_ref().and_then(|m| m.inboxes.first().map(|i| i.id.clone())));
    let selected = RwSignal::new(inbox.or(first));
    view! {
        <div class="settings">
            {move || ctx.me.get().map(|m| view! {
                <div class="menu-user settings-user">
                    <span class=format!("avatar av-{}", m.user.color)>{m.user.initials.clone()}</span>
                    <span class="menu-copy"><b>{m.user.name.clone()}</b><small>{m.user.email.clone()}</small></span>
                </div>
            })}
            <p class="hint">"Your name and email come from your company sign-in. Pick a mailbox to choose your default signature there."</p>
            <label>"Mailbox"
                <select on:change=move |ev| selected.set(Some(event_target_value(&ev)))>
                    {move || ctx.me.get().map(|m| m.inboxes.into_iter().map(|i| {
                        let sel = selected.get_untracked().as_deref() == Some(i.id.as_str());
                        view! { <option value=i.id.clone() selected=sel>{format!("{} · {}", i.display_name, i.address)}</option> }
                    }).collect_view())}
                </select>
            </label>
            {move || selected.get().map(|id| view! { <SignatureSettings inbox=id/> })}
        </div>
    }
}

/// Shared signature library of one inbox plus the user's own default.
/// Used in personal Settings and on the Manage mailbox page.
#[component]
pub fn SignatureSettings(inbox: String) -> impl IntoView {
    let ctx = ctx();
    let list = RwSignal::new(None::<SignatureList>);
    let editing = RwSignal::new(None::<(Option<String>, String, String)>);
    let inbox_ref0 = inbox.clone();
    let can_edit = Memo::new(move |_| ctx.inbox(&inbox_ref0).map(|i| i.role >= Role::Agent).unwrap_or(false));
    let inbox_ref = StoredValue::new(inbox.clone());
    let reload = move || {
        let inbox = inbox_ref.get_value();
        spawn_local(async move {
            match api::get::<SignatureList>(&format!("/inboxes/{}/signatures", api::enc(&inbox))).await {
                Ok(l) => list.set(Some(l)),
                Err(e) => ctx.error(&e),
            }
        });
    };
    Effect::new(move |_| reload());

    let choose = move |id: Option<String>| {
        let inbox = inbox_ref.get_value();
        spawn_local(async move {
            match api::put::<_, ActionResult>(&format!("/inboxes/{}/signature-choice", api::enc(&inbox)), &SignatureChoice { signature_id: id }).await {
                Ok(r) => {
                    ctx.toast(r.message, None);
                    reload();
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    let save = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let Some((id, name, body)) = editing.get_untracked() else { return };
        let inbox = inbox_ref.get_value();
        spawn_local(async move {
            let input = SignatureInput { name, body };
            let r = match id {
                Some(id) => api::put::<_, ActionResult>(&format!("/inboxes/{}/signatures/{id}", api::enc(&inbox)), &input).await,
                None => api::post::<_, ActionResult>(&format!("/inboxes/{}/signatures", api::enc(&inbox)), &input).await,
            };
            match r {
                Ok(r) => {
                    ctx.toast(r.message, None);
                    editing.set(None);
                    reload();
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    let remove = move |id: String| {
        if !crate::util::confirm("Delete this signature for everyone in the inbox?") {
            return;
        }
        let inbox = inbox_ref.get_value();
        spawn_local(async move {
            match api::delete::<ActionResult>(&format!("/inboxes/{}/signatures/{id}", api::enc(&inbox))).await {
                Ok(r) => {
                    ctx.toast(r.message, None);
                    reload();
                }
                Err(e) => ctx.error(&e),
            }
        });
    };

    view! {
        <div class="settings">
            <p class="hint">"Signatures are shared by everyone in this inbox. Your default is personal. Placeholders: "
                <code>"{{name}}"</code>", "<code>"{{email}}"</code>", "<code>"{{inbox}}"</code>"."</p>
            <label>"My default signature"
                <select on:change=move |ev| { let v = event_target_value(&ev); choose(if v.is_empty() { None } else { Some(v) }); }>
                    <option value="">"No signature"</option>
                    {move || list.get().map(|l| {
                        let def = l.my_default.clone();
                        l.signatures.into_iter().map(|s| {
                            let sel = def.as_deref() == Some(s.id.as_str());
                            view! { <option value=s.id.clone() selected=sel>{s.name.clone()}</option> }
                        }).collect_view()
                    })}
                </select>
            </label>
            <div class="sig-list">
                {move || list.get().map(|l| l.signatures.into_iter().map(|s| {
                    let edit = (Some(s.id.clone()), s.name.clone(), s.body.clone());
                    let id = s.id.clone();
                    view! {
                        <div class="sig-item">
                            <div><b>{s.name.clone()}</b><small>{s.updated_by.clone().map(|u| format!("Last edited by {u}")).unwrap_or_default()}</small></div>
                            <pre>{s.body.clone()}</pre>
                            {can_edit.get().then(|| view! {
                                <div class="dialog-actions">
                                    <button class="icon-text" on:click=move |_| editing.set(Some(edit.clone()))>"Edit"</button>
                                    <button class="icon-text danger" on:click=move |_| remove(id.clone())>"Delete"</button>
                                </div>
                            })}
                        </div>
                    }
                }).collect_view())}
            </div>
            {move || match editing.get() {
                Some((_, name, body)) => view! {
                    <form class="sig-form" on:submit=save>
                        <label>"Name"<input required=true prop:value=name on:input=move |ev| editing.update(|e| if let Some(e) = e { e.1 = event_target_value(&ev) })/></label>
                        <label>"Signature"<textarea prop:value=body on:input=move |ev| editing.update(|e| if let Some(e) = e { e.2 = event_target_value(&ev) })></textarea></label>
                        <div class="dialog-actions">
                            <button class="primary" type="submit">"Save signature"</button>
                            <button class="icon-text" type="button" on:click=move |_| editing.set(None)>"Cancel"</button>
                        </div>
                    </form>
                }.into_any(),
                None => view! {
                    <Show when=move || can_edit.get()>
                        <button class="icon-text" on:click=move |_| editing.set(Some((None, String::new(), "Best regards,\n{{name}}\n{{inbox}}".into())))>
                            <i inner_html=icon("plus")></i>"New signature"
                        </button>
                    </Show>
                }.into_any(),
            }}
        </div>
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

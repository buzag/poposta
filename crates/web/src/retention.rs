//! Message retention card: the rule of all mailboxes (Admin → Mailboxes) and
//! a mailbox's own (Admin → Mailboxes → the mailbox), which by default
//! follows it. Only PoPosta admins change it.

use crate::api;
use crate::state::ctx;
use crate::util::icon;
use leptos::prelude::*;
use leptos::task::spawn_local;
use poposta_api_types::{ActionResult, RetentionSettings, RetentionUpdate};

const DEFAULT_DAYS: i32 = 180;

/// "kept at least 180 days" / "can be deleted at once"
fn rule_text(days: i32) -> String {
    match days {
        0 => "can be deleted at once".into(),
        1 => "is kept at least 1 day after it was sent or received".into(),
        d => format!("is kept at least {d} days after it was sent or received"),
    }
}

#[component]
pub fn RetentionCard(#[prop(optional)] slug: Option<String>) -> impl IntoView {
    let ctx = ctx();
    let server = slug.is_none();
    let path = match &slug {
        Some(s) => format!("/inboxes/{}/retention", api::enc(s)),
        None => "/retention".to_string(),
    };
    let info = RwSignal::new(None::<RetentionSettings>);
    let reload = RwSignal::new(0u32);
    let editing = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let inherit = RwSignal::new(true);
    let keep = RwSignal::new(true);
    let days = RwSignal::new(DEFAULT_DAYS.to_string());
    let initial = RwSignal::new((true, true, String::new()));
    let path_load = path.clone();
    Effect::new(move |_| {
        let _ = reload.get();
        let p = path_load.clone();
        spawn_local(async move {
            match api::get::<RetentionSettings>(&p).await {
                Ok(r) => info.set(Some(r)),
                Err(e) => ctx.error(&e),
            }
        });
    });
    let open = move |_| {
        let Some(r) = info.get_untracked() else { return };
        inherit.set(!server && r.inherit);
        keep.set(r.min_days > 0);
        days.set(if r.min_days > 0 { r.min_days.to_string() } else { DEFAULT_DAYS.to_string() });
        initial.set((inherit.get_untracked(), keep.get_untracked(), days.get_untracked()));
        editing.set(true);
    };
    let dirty = move || {
        initial.with(|(i, k, d)| {
            let own = !inherit.get();
            inherit.get() != *i || (own && (keep.get() != *k || (keep.get() && days.with(|x| x.trim() != d.trim()))))
        })
    };
    let save = move |_| {
        let n = if keep.get_untracked() { days.get_untracked().trim().parse::<i32>().unwrap_or(-1) } else { 0 };
        if n < 0 || (keep.get_untracked() && n == 0) {
            ctx.toast("Enter the number of days (1 or more)", None);
            return;
        }
        let body = RetentionUpdate { inherit: inherit.get_untracked(), min_days: n };
        let p = path.clone();
        busy.set(true);
        spawn_local(async move {
            let r = api::put::<_, ActionResult>(&p, &body).await;
            busy.set(false);
            match r {
                Ok(r) => {
                    ctx.toast(r.message, None);
                    editing.set(false);
                    reload.update(|n| *n += 1);
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    let title = if server { "Message retention of all mailboxes" } else { "Message retention" };
    view! {
        <section class="card retention-card">
            <div class="card-head">
                <h2>{title}</h2>
                {move || info.get().filter(|r| r.can_edit && !editing.get()).map(|_| view! {
                    <button class="icon-text" on:click=open><i inner_html=icon("pen")></i>"Change"</button>
                })}
            </div>
            {move || info.get().map(|r| {
                if editing.get() {
                    let global = r.global_days;
                    return view! {
                        <div class="work-form">
                            {(!server).then(|| view! {
                                <div class="switch-row">
                                    <label class="switch">
                                        <input type="checkbox" prop:checked=move || inherit.get() on:change=move |ev| inherit.set(event_target_checked(&ev))/>
                                        <span class="slider"></span>
                                    </label>
                                    <div>
                                        <b>"Follow the rule of all mailboxes"</b>
                                        <small>{format!("Mail {}.", rule_text(global))}</small>
                                    </div>
                                </div>
                            })}
                            <Show when=move || server || !inherit.get()>
                                <div class="work-mode" role="radiogroup" aria-label="Deleting mail">
                                    <label class="radio-line"><input type="radio" name=format!("ret-{server}") prop:checked=move || !keep.get() on:change=move |_| keep.set(false)/>
                                        <span>"Allow deleting at once"<br/><small class="muted">"Managers can delete mail forever from Trash right away."</small></span></label>
                                    <label class="radio-line"><input type="radio" name=format!("ret-{server}") prop:checked=move || keep.get() on:change=move |_| keep.set(true)/>
                                        <span>"Keep mail for at least "
                                            <input class="days-input" type="number" min="1" max="36500" aria-label="Days" disabled=move || !keep.get()
                                                prop:value=move || days.get() on:input=move |ev| days.set(event_target_value(&ev))/>
                                            " days after it was sent or received"<br/>
                                            <small class="muted">"Until then nobody can delete it forever, not even from Trash."</small></span></label>
                                </div>
                            </Show>
                            <div class="work-actions">
                                <button class="primary" disabled=move || busy.get() || !dirty() on:click=save.clone()>"Save"</button>
                                <button on:click=move |_| editing.set(false)>"Cancel"</button>
                            </div>
                        </div>
                    }.into_any();
                }
                let rule = format!("Mail {}, also in Trash.", rule_text(r.min_days));
                let source = match (server, r.inherit) {
                    (true, _) => "Used by every mailbox that has no rule of its own.".to_string(),
                    (false, true) => "Follows the rule of all mailboxes.".to_string(),
                    (false, false) => format!("This mailbox's own rule (all mailboxes: {}).", if r.global_days == 0 { "no minimum".to_string() } else { format!("{} days", r.global_days) }),
                };
                view! {
                    <p>{rule}</p>
                    <p class="muted small">{source}" "{format!(
                        "Trash and Spam are emptied automatically {} days after mail is put there, or when its retention ends, whichever is later. Only Managers can delete forever.",
                        r.trash_days
                    )}</p>
                    {(!r.can_edit).then(|| view! { <p class="muted small">"Set by a PoPosta admin."</p> })}
                }.into_any()
            })}
        </section>
    }
}

//! Address book page (/i/:inbox/contacts): each mailbox has its own, shared
//! by its team. People you write to are added on their own; entries can be
//! added, renamed and removed here.

use crate::api;
use crate::state::{ctx, ComposeInit};
use crate::ui::MailboxChip;
use crate::util::icon;
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_meta::Title;
use leptos_router::hooks::use_params_map;
use poposta_api_types::*;

#[component]
pub fn AddressBook() -> impl IntoView {
    let ctx = ctx();
    let params = use_params_map();
    let slug = Memo::new(move |_| params.read().get("inbox").unwrap_or_else(|| "all".into()));
    let all = move || slug.get() == "all";
    let q = RwSignal::new(String::new());
    let contacts = RwSignal::new(None::<Vec<Contact>>);
    let reload = RwSignal::new(0u64);
    let seq = RwSignal::new(0u64);
    // "" all, "custom" named by hand, "auto" kept automatically.
    let kind = RwSignal::new(String::new());
    let selected = RwSignal::new(std::collections::HashSet::<String>::new());

    Effect::new(move |_| {
        let (s, text, k, _) = (slug.get(), q.get(), kind.get(), reload.get());
        let g = seq.get_untracked() + 1;
        seq.set(g);
        crate::util::after(if text.is_empty() { 0 } else { 150 }, move || {
            if seq.get_untracked() != g {
                return;
            }
            spawn_local(async move {
                let url = format!("/contacts?inbox={}&q={}&kind={}", api::enc(&s), api::enc(text.trim()), k);
                match api::get::<Vec<Contact>>(&url).await {
                    Ok(list) if seq.get_untracked() == g => {
                        // Keep only selections still in view.
                        selected.update(|sel| sel.retain(|id| list.iter().any(|c| &c.id == id)));
                        contacts.set(Some(list));
                    }
                    Ok(_) => {}
                    Err(e) => ctx.error(&e),
                }
            });
        });
    });

    // Mailboxes whose address book I can change (Drafter and up).
    let writable = move || -> Vec<InboxInfo> {
        ctx.me.with(|m| m.as_ref().map(|m| m.inboxes.iter().filter(|i| i.role >= Role::Drafter).cloned().collect()).unwrap_or_default())
    };
    let can_edit = move |inbox_id: &str| ctx.inbox(inbox_id).map(|i| i.role >= Role::Drafter).unwrap_or(false);

    // The New contact form opens from the main button (sidebar, tab bar or
    // the round button on phones).
    let adding = RwSignal::new(false);
    Effect::new(move |prev: Option<u64>| {
        let n = ctx.new_contact.get();
        if prev.is_some_and(|p| p != n) {
            adding.set(true);
            crate::util::after(30, || crate::util::focus("new-contact-email"));
        }
        n
    });
    let new_email = RwSignal::new(String::new());
    let new_name = RwSignal::new(String::new());
    let new_inbox = RwSignal::new(String::new());
    let add = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let target = if all() {
            let picked = new_inbox.get_untracked();
            if picked.is_empty() { writable().first().map(|i| i.id.clone()).unwrap_or_default() } else { picked }
        } else {
            ctx.inbox(&slug.get_untracked()).map(|i| i.id).unwrap_or_default()
        };
        let req = ContactInput { email: new_email.get_untracked(), name: new_name.get_untracked() };
        spawn_local(async move {
            match api::post::<_, Contact>(&format!("/inboxes/{}/contacts", api::enc(&target)), &req).await {
                Ok(c) => {
                    ctx.toast(format!("{} added", c.email), None);
                    new_email.set(String::new());
                    new_name.set(String::new());
                    adding.set(false);
                    reload.update(|r| *r += 1);
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    let save = move |c: Contact, name: String, email: String| {
        if name == c.name && email == c.email {
            return;
        }
        let req = ContactInput { email, name };
        spawn_local(async move {
            match api::put::<_, Contact>(&format!("/contacts/{}", c.id), &req).await {
                Ok(_) => ctx.toast("Contact saved", None),
                Err(e) => ctx.error(&e),
            }
            reload.update(|r| *r += 1);
        });
    };
    let remove = move |c: Contact| {
        let id = c.id.clone();
        ctx.ask(
            "Remove from the address book?",
            format!("{} is removed for everyone in this mailbox. Writing to them again adds them back.", c.recipient()),
            "Remove",
            move || {
                let id = id.clone();
                spawn_local(async move {
                    match api::delete::<ActionResult>(&format!("/contacts/{id}")).await {
                        Ok(r) => ctx.toast(r.message, None),
                        Err(e) => ctx.error(&e),
                    }
                    reload.update(|r| *r += 1);
                });
            },
        );
    };
    // Selected entries named by hand go back to automatic: replies may
    // update their names from now on.
    let make_automatic = move || {
        let ids: Vec<String> = selected.get_untracked().into_iter().collect();
        if ids.is_empty() {
            return;
        }
        spawn_local(async move {
            match api::post::<_, ActionResult>("/contacts/automatic", &ContactIds { ids }).await {
                Ok(r) => {
                    ctx.toast(r.message, None);
                    selected.set(Default::default());
                }
                Err(e) => ctx.error(&e),
            }
            reload.update(|r| *r += 1);
        });
    };
    let write_to = move |c: Contact| {
        let Some(i) = ctx.inbox(&c.inbox_id).filter(|i| i.role >= Role::Drafter) else {
            ctx.toast("You can read this mailbox but not write from it", None);
            return;
        };
        ctx.compose.set(Some(ComposeInit { inbox_id: i.id.clone(), from: i.address.clone(), to: format!("{}, ", c.recipient()), ..Default::default() }));
    };

    let title = move || match ctx.inbox(&slug.get()) {
        Some(i) => format!("Address book · {} — PoPosta", i.display_name),
        None => "Address book · All inboxes — PoPosta".to_string(),
    };

    view! {
        <Title text=title/>
        <section class="address-book">
            <div class="mail-controls">
                <div class="toolbar">
                    {move || match ctx.inbox(&slug.get()) {
                        Some(i) => view! { <span class="list-scope"><MailboxChip inbox=i/></span> }.into_any(),
                        None => view! { <span class="list-scope all-scope"><span class="mbx-mark">"All"</span>"All inboxes"</span> }.into_any(),
                    }}
                    <span class="list-heading">"Address book"</span>
                    <span>{move || contacts.with(|c| c.as_ref().map(|c| format!("{} {}", c.len(), if c.len() == 1 { "contact" } else { "contacts" })).unwrap_or_default())}</span>
                </div>
                <div class="toolbar">
                    <input class="book-search" type="search" placeholder="Search names and addresses" aria-label="Search the address book"
                        prop:value=move || q.get() on:input=move |ev| q.set(event_target_value(&ev))/>
                    <div class="segmented book-filter" role="group" aria-label="Show">
                        {[("", "All", "Everyone"), ("custom", "Custom", "Names added or edited by hand: replies don't change them"), ("auto", "Automatic", "Added from sent mail; names follow replies")].into_iter().map(|(v, l, t)| view! {
                            <button class:on=move || kind.get() == v title=t on:click=move |_| { kind.set(v.to_string()); selected.set(Default::default()); }>{l}</button>
                        }).collect_view()}
                    </div>
                </div>
            </div>
            <div class="book-body">
                <p class="hint">"People you write to are added automatically, and their names are filled in when they reply. They are suggested as you type in To, Cc and Bcc."</p>
                <Show when=move || adding.get() && !writable().is_empty() && (all() || ctx.inbox(&slug.get()).map(|i| i.role >= Role::Drafter).unwrap_or(false))>
                    <form class="book-add card" on:submit=add on:keydown=move |ev| if ev.key() == "Escape" { adding.set(false) }>
                        <b>"New contact"</b>
                        <input id="new-contact-email" type="email" required=true placeholder="email@address" prop:value=move || new_email.get() on:input=move |ev| new_email.set(event_target_value(&ev))/>
                        <input placeholder="Name (optional)" prop:value=move || new_name.get() on:input=move |ev| new_name.set(event_target_value(&ev))/>
                        <Show when=all>
                            <select aria-label="Mailbox" on:change=move |ev| new_inbox.set(event_target_value(&ev))>
                                {move || writable().into_iter().map(|i| view! { <option value=i.id.clone()>{i.display_name.clone()}</option> }).collect_view()}
                            </select>
                        </Show>
                        <button class="primary" type="submit">"Add"</button>
                        <button type="button" class="icon-text" on:click=move |_| adding.set(false)>"Cancel"</button>
                    </form>
                </Show>
                <Show when=move || !selected.with(|s| s.is_empty())>
                    <div class="book-selection">
                        <b>{move || { let n = selected.with(|s| s.len()); format!("{n} selected") }}</b>
                        <button class="icon-text" title="Replies may update these names from now on" on:click=move |_| make_automatic()>
                            <i inner_html=icon("refresh")></i>"Make automatic"
                        </button>
                        <button class="icon-text" on:click=move |_| selected.set(Default::default())>"Clear"</button>
                    </div>
                </Show>
                {move || match contacts.get() {
                    None => view! { <div class="loading-state"><span class="spinner"></span>"Loading contacts…"</div> }.into_any(),
                    Some(list) if list.is_empty() => view! {
                        <div class="empty">{
                            if !q.with(|q| q.trim().is_empty()) { "Nobody matches your search." }
                            else if kind.with(|k| k == "custom") { "No custom names: every entry follows replies." }
                            else if kind.with(|k| k == "auto") { "No automatic entries." }
                            else { "No contacts yet. Send mail, or use New contact." }
                        }</div>
                    }.into_any(),
                    Some(list) => {
                        let show_all = all();
                        // Select all: every entry in view that I can change.
                        let selectable: Vec<String> = list.iter().filter(|c| can_edit(&c.inbox_id)).map(|c| c.id.clone()).collect();
                        let sel_all = selectable.clone();
                        let all_on = move || !sel_all.is_empty() && selected.with(|s| sel_all.iter().all(|id| s.contains(id)));
                        let toggle_all = move |on: bool| selected.update(|s| if on { s.extend(selectable.iter().cloned()) } else { s.clear() });
                        view! {
                        <table class="book-table">
                            <thead><tr>
                                <th class="book-check"><input type="checkbox" aria-label="Select all" prop:checked=all_on
                                    on:change=move |ev| toggle_all(event_target_checked(&ev))/></th>
                                <th>"Name"</th><th>"Email"</th>
                                <Show when=all><th>"Mailbox"</th></Show>
                                <th>"Written to"</th><th></th>
                            </tr></thead>
                            <tbody>
                                {list.into_iter().map(|c| {
                                    let editable = can_edit(&c.inbox_id);
                                    let name = RwSignal::new(c.name.clone());
                                    let email = RwSignal::new(c.email.clone());
                                    let (c1, c2, c3, c4) = (c.clone(), c.clone(), c.clone(), c.clone());
                                    let chip = show_all.then(|| {
                                        let chip = ctx.inbox(&c.inbox_id).map(|i| view! { <MailboxChip inbox=i/> });
                                        view! { <td class="book-mbx">{chip}</td> }
                                    });
                                    let color = poposta_core::display::avatar_color(&c.email);
                                    let initials = poposta_core::display::initials(if c.name.is_empty() { &c.email } else { &c.name });
                                    let used = match (c.use_count, c.auto) {
                                        (0, _) => "—".to_string(),
                                        (1, _) => "once".to_string(),
                                        (n, _) => format!("{n} times"),
                                    };
                                    let id = c.id.clone();
                                    let id2 = c.id.clone();
                                    let id3 = c.id.clone();
                                    view! {
                                        <tr class:selected=move || selected.with(|s| s.contains(&id))>
                                            <td class="book-check">{editable.then(|| view! {
                                                <input type="checkbox" aria-label="Select" prop:checked=move || selected.with(|s| s.contains(&id2))
                                                    on:change={ let id = id3.clone(); move |ev| { let on = event_target_checked(&ev); selected.update(|s| { if on { s.insert(id.clone()); } else { s.remove(&id); } }); } }/>
                                            })}</td>
                                            <td class="book-name">
                                                <span class=format!("avatar mini av-{color}")>{initials}</span>
                                                <input placeholder="Add a name" prop:value=move || name.get() prop:readonly=!editable
                                                    on:input=move |ev| name.set(event_target_value(&ev))
                                                    on:change=move |_| save(c1.clone(), name.get_untracked().trim().to_string(), email.get_untracked().trim().to_string())/>
                                                {(!c.auto).then(|| view! {
                                                    <span class="badge-custom" title="Added or edited by hand: replies don't change this name">"Custom"</span>
                                                })}
                                            </td>
                                            <td class="book-email"><input type="email" prop:value=move || email.get() prop:readonly=!editable
                                                on:input=move |ev| email.set(event_target_value(&ev))
                                                on:change=move |_| save(c2.clone(), name.get_untracked().trim().to_string(), email.get_untracked().trim().to_string())/></td>
                                            {chip}
                                            <td class="muted book-used" title=if c.auto { "Added automatically from sent mail" } else { "Added or edited by hand" }>{used}</td>
                                            <td class="book-actions">
                                                <button class="icon" data-tip="Write to" aria-label="Write to" on:click=move |_| write_to(c3.clone())><i inner_html=icon("pen")></i></button>
                                                {editable.then(|| view! {
                                                    <button class="icon" data-tip="Remove" aria-label="Remove" on:click=move |_| remove(c4.clone())><i inner_html=icon("trash")></i></button>
                                                })}
                                            </td>
                                        </tr>
                                    }
                                }).collect_view()}
                            </tbody>
                        </table>
                    }.into_any()
                    }
                }}
            </div>
        </section>
    }
}

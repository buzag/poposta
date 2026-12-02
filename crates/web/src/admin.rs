//! Admin screens: inboxes, aliases, members and roles, audit log.

use crate::api;
use crate::state::ctx;
use crate::util::{self, icon};
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_meta::Title;
use poposta_api_types::*;

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Inboxes,
    Audit,
}

#[component]
pub fn AdminPage() -> impl IntoView {
    let ctx = ctx();
    let overview = RwSignal::new(None::<AdminOverview>);
    let error = RwSignal::new(None::<String>);
    let tab = RwSignal::new(Tab::Inboxes);
    let version = RwSignal::new(0u64);
    Effect::new(move |_| {
        let _ = version.get();
        spawn_local(async move {
            match api::get::<AdminOverview>("/admin/overview").await {
                Ok(o) => overview.set(Some(o)),
                Err(e) => error.set(Some(e.message)),
            }
        });
    });
    let reload = move || {
        version.update(|v| *v += 1);
        ctx.refresh_me();
    };
    let is_admin = move || ctx.me.with(|m| m.as_ref().map(|m| m.is_admin).unwrap_or(false));

    view! {
        <Title text="Admin — PoPosta"/>
        <div class="admin">
            <header class="admin-head">
                <div class="brand"><span class="brand-icon" inner_html=util::LOGO></span><span>"PoPosta"</span><span class="admin-badge">"Admin"</span></div>
                <nav class="tabs">
                    <button class:active=move || tab.get() == Tab::Inboxes on:click=move |_| tab.set(Tab::Inboxes)>"Inboxes & members"</button>
                    <Show when=is_admin>
                        <button class:active=move || tab.get() == Tab::Audit on:click=move |_| tab.set(Tab::Audit)>"Audit log"</button>
                    </Show>
                </nav>
                <a class="icon-text" href="/"><i inner_html=icon("back")></i>"Back to mail"</a>
            </header>
            {move || error.get().map(|e| view! { <div class="empty">{e}</div> })}
            {move || match tab.get() {
                Tab::Inboxes => view! {
                    <div class="admin-body">
                        <Show when=is_admin>
                            <CreateInbox domains=Signal::derive(move || overview.with(|o| o.as_ref().map(|o| o.domains.clone()).unwrap_or_default())) on_done=Callback::new(move |_| reload())/>
                        </Show>
                        {move || overview.get().map(|o| {
                            let users = o.users.clone();
                            o.inboxes.into_iter().map(|i| view! { <InboxCard inbox=i users=users.clone() admin=is_admin() on_change=Callback::new(move |_| reload())/> }).collect_view()
                        })}
                    </div>
                }.into_any(),
                Tab::Audit => view! { <AuditLog/> }.into_any(),
            }}
            <AdminToasts/>
        </div>
    }
}

#[component]
fn AdminToasts() -> impl IntoView {
    let ctx = ctx();
    view! {
        <div class="toasts" role="status" aria-live="polite">
            <For each=move || ctx.toasts.get() key=|t| t.id let:t>
                <div class="toast"><span>{t.text.clone()}</span></div>
            </For>
        </div>
    }
}

#[component]
fn CreateInbox(domains: Signal<Vec<String>>, on_done: Callback<()>) -> impl IntoView {
    let ctx = ctx();
    let open = RwSignal::new(false);
    let local = RwSignal::new(String::new());
    let domain = RwSignal::new(String::new());
    let name = RwSignal::new(String::new());
    let sig = RwSignal::new("Best regards,\n{{name}}\n{{inbox}}".to_string());
    let busy = RwSignal::new(false);
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let d = if domain.get_untracked().is_empty() { domains.get_untracked().first().cloned().unwrap_or_default() } else { domain.get_untracked() };
        let req = CreateInboxRequest {
            local_part: local.get_untracked(),
            domain: d,
            display_name: name.get_untracked(),
            signature_name: "Default".into(),
            signature_body: sig.get_untracked(),
        };
        busy.set(true);
        spawn_local(async move {
            match api::post::<_, AdminInbox>("/admin/inboxes", &req).await {
                Ok(i) => {
                    ctx.toast(format!("{} created", i.address), None);
                    open.set(false);
                    local.set(String::new());
                    name.set(String::new());
                    on_done.run(());
                }
                Err(e) => ctx.error(&e),
            }
            busy.set(false);
        });
    };
    view! {
        <Show when=move || open.get() fallback=move || view! {
            <button class="primary new-inbox" on:click=move |_| open.set(true)><i inner_html=icon("plus")></i>"New inbox"</button>
        }>
            <form class="card form-grid" on:submit=submit>
                <h2>"New inbox"</h2>
                <label>"Address"
                    <div class="address-input">
                        <input required=true placeholder="sales" prop:value=move || local.get() on:input=move |ev| local.set(event_target_value(&ev))/>
                        <span>"@"</span>
                        <select on:change=move |ev| domain.set(event_target_value(&ev))>
                            {move || domains.get().into_iter().map(|d| view! { <option value=d.clone()>{d.clone()}</option> }).collect_view()}
                        </select>
                    </div>
                </label>
                <label>"Display name"<input required=true placeholder="Sales" prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev))/></label>
                <label>"First shared signature"<textarea prop:value=move || sig.get() on:input=move |ev| sig.set(event_target_value(&ev))></textarea></label>
                <div class="dialog-actions">
                    <button class="primary" type="submit" prop:disabled=move || busy.get()>{move || if busy.get() { "Creating…" } else { "Create inbox" }}</button>
                    <button class="icon-text" type="button" on:click=move |_| open.set(false)>"Cancel"</button>
                </div>
            </form>
        </Show>
    }
}

#[component]
fn InboxCard(inbox: AdminInbox, users: Vec<Person>, admin: bool, on_change: Callback<()>) -> impl IntoView {
    let ctx = ctx();
    let id = StoredValue::new(inbox.id.clone());
    let invite_emails = RwSignal::new(String::new());
    let invite_role = RwSignal::new(Role::Agent);
    let alias = RwSignal::new(String::new());
    let display = RwSignal::new(inbox.display_name.clone());
    let autolabel = RwSignal::new(inbox.autolabel_mode.clone());

    let call = move |fut: std::pin::Pin<Box<dyn std::future::Future<Output = api::ApiResult<AdminInbox>>>>, ok: &'static str| {
        spawn_local(async move {
            match fut.await {
                Ok(_) => {
                    ctx.toast(ok, None);
                    on_change.run(());
                }
                Err(e) => ctx.error(&e),
            }
        });
    };

    let invite = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let emails: Vec<String> = invite_emails.get_untracked().split([',', ';', '\n', ' ']).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        if emails.is_empty() {
            return;
        }
        let req = InviteRequest { emails, role: invite_role.get_untracked() };
        let url = format!("/admin/inboxes/{}/invites", id.get_value());
        invite_emails.set(String::new());
        call(Box::pin(async move { api::post::<_, AdminInbox>(&url, &req).await }), "Invitations saved");
    };
    let set_role = move |email: String, role: Option<Role>| {
        if role.is_none() && !util::confirm(&format!("Remove {email} from this inbox? Access ends immediately.")) {
            return;
        }
        let url = format!("/admin/inboxes/{}/members", id.get_value());
        let req = RoleChange { email, role };
        call(Box::pin(async move { api::put::<_, AdminInbox>(&url, &req).await }), if role.is_some() { "Role updated" } else { "Member removed" });
    };
    let add_alias = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let url = format!("/admin/inboxes/{}/aliases", id.get_value());
        let req = AliasRequest { address: alias.get_untracked() };
        alias.set(String::new());
        call(Box::pin(async move { api::post::<_, AdminInbox>(&url, &req).await }), "Alias added");
    };
    let save_settings = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let url = format!("/admin/inboxes/{}", id.get_value());
        let req = InboxSettingsRequest { display_name: display.get_untracked(), autolabel_mode: autolabel.get_untracked() };
        call(Box::pin(async move { api::put::<_, AdminInbox>(&url, &req).await }), "Settings saved");
    };

    let known: Vec<String> = users.iter().map(|u| u.email.clone()).collect();
    let datalist_id = format!("users-{}", inbox.slug);
    view! {
        <section class="card inbox-card">
            <header>
                <span class="workspace-mark">{poposta_core::display::initials(&inbox.display_name)}</span>
                <div><h2>{inbox.display_name.clone()}</h2><small>{inbox.address.clone()}</small></div>
            </header>
            <form class="inline-form" on:submit=save_settings>
                <label>"Display name"<input prop:value=move || display.get() on:input=move |ev| display.set(event_target_value(&ev))/></label>
                <label>"Plus-address labels"
                    <select on:change=move |ev| autolabel.set(event_target_value(&ev))>
                        <option value="existing" selected=inbox.autolabel_mode != "create">"Only existing labels"</option>
                        <option value="create" selected=inbox.autolabel_mode == "create">"Create missing labels (max 200)"</option>
                    </select>
                </label>
                <button class="icon-text" type="submit">"Save"</button>
            </form>
            <h3>"Addresses"</h3>
            <ul class="chips">
                <li class="chip primary-chip">{inbox.address.clone()}</li>
                {inbox.aliases.iter().map(|a| {
                    let a2 = a.clone();
                    view! {
                        <li class="chip">{a.clone()}
                            {admin.then(|| view! {
                                <button class="tag-x" aria-label="Remove alias" on:click=move |_| {
                                    let url = format!("/admin/inboxes/{}/aliases/{}", id.get_value(), api::enc(&a2));
                                    call(Box::pin(async move { api::delete::<AdminInbox>(&url).await }), "Alias removed");
                                }>"×"</button>
                            })}
                        </li>
                    }
                }).collect_view()}
            </ul>
            {admin.then(|| view! {
                <form class="inline-form" on:submit=add_alias>
                    <input type="email" placeholder="alias@domain" prop:value=move || alias.get() on:input=move |ev| alias.set(event_target_value(&ev))/>
                    <button class="icon-text" type="submit">"Add alias"</button>
                </form>
            })}
            <h3>"Members"</h3>
            <table class="members">
                <thead><tr><th>"Person"</th><th>"Role"</th><th></th></tr></thead>
                <tbody>
                    {inbox.members.iter().map(|m| {
                        let email = m.email.clone();
                        let email2 = m.email.clone();
                        let role = m.role;
                        view! {
                            <tr>
                                <td>
                                    {match &m.person {
                                        Some(p) => view! { <span class="person"><span class=format!("avatar av-{}", p.color)>{p.initials.clone()}</span><span><b>{p.name.clone()}</b><small>{p.email.clone()}</small></span></span> }.into_any(),
                                        None => view! { <span class="person"><span class="avatar">"?"</span><span><b>{m.email.clone()}</b><small>"Invited — joins on first sign-in"</small></span></span> }.into_any(),
                                    }}
                                </td>
                                <td>
                                    <select on:change=move |ev| set_role(email.clone(), Role::parse(&event_target_value(&ev)))>
                                        {[Role::Viewer, Role::Agent, Role::Manager].into_iter().map(|r| view! {
                                            <option value=r.as_str() selected=r == role>{r.label()}</option>
                                        }).collect_view()}
                                    </select>
                                </td>
                                <td><button class="icon-text danger" on:click=move |_| set_role(email2.clone(), None)>"Remove"</button></td>
                            </tr>
                        }
                    }).collect_view()}
                </tbody>
            </table>
            <form class="inline-form" on:submit=invite>
                <input list=datalist_id.clone() placeholder="Add people by email (comma separated)" prop:value=move || invite_emails.get()
                    on:input=move |ev| invite_emails.set(event_target_value(&ev))/>
                <datalist id=datalist_id>{known.into_iter().map(|e| view! { <option value=e></option> }).collect_view()}</datalist>
                <select on:change=move |ev| invite_role.set(Role::parse(&event_target_value(&ev)).unwrap_or(Role::Agent))>
                    <option value="viewer">"Viewer"</option>
                    <option value="agent" selected=true>"Agent"</option>
                    <option value="manager">"Manager"</option>
                </select>
                <button class="primary" type="submit">"Add"</button>
            </form>
            <p class="hint">"Viewer: read. Agent: reply, send, labels, archive, delete. Manager: also manages members of this inbox."</p>
        </section>
    }
}

#[component]
fn AuditLog() -> impl IntoView {
    let ctx = ctx();
    let rows = RwSignal::new(Vec::<AuditEntry>::new());
    spawn_local(async move {
        match api::get::<Vec<AuditEntry>>("/admin/audit?limit=300").await {
            Ok(r) => rows.set(r),
            Err(e) => ctx.error(&e),
        }
    });
    view! {
        <div class="admin-body">
            <section class="card">
                <h2>"Audit log"</h2>
                <p class="hint">"Append-only. Sends, deletes, membership and signature changes, and every thread action, from every client."</p>
                <table class="audit">
                    <thead><tr><th>"When"</th><th>"Who"</th><th>"Inbox"</th><th>"Action"</th><th>"Detail"</th><th>"Via"</th></tr></thead>
                    <tbody>
                        <For each=move || rows.get() key=|r| (r.at, r.action.clone(), r.thread_id.clone(), r.detail.clone()) let:r>
                            <tr>
                                <td>{util::full_time(r.at)}</td>
                                <td>{r.actor.clone().unwrap_or_else(|| "system".into())}</td>
                                <td>{r.inbox.clone().unwrap_or_default()}</td>
                                <td><code>{r.action.clone()}</code></td>
                                <td>{r.detail.clone().or(r.thread_id.clone().map(|t| format!("thread {t}"))).unwrap_or_default()}</td>
                                <td>{r.via.clone()}</td>
                            </tr>
                        </For>
                    </tbody>
                </table>
            </section>
        </div>
    }
}

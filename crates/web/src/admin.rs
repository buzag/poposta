//! Admin area: its own screen with a left nav — Mailboxes (list, new,
//! manage), Users, System settings and the audit log.

use crate::api;
use crate::dialogs::SignatureSettings;
use crate::state::ctx;
use crate::ui::MailboxMark;
use crate::util::{self, icon};
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_meta::Title;
use leptos_router::components::{Outlet, A};
use leptos_router::hooks::{use_location, use_navigate, use_params_map};
use poposta_api_types::*;
use std::future::Future;
use std::pin::Pin;

/// Admin overview shared by the admin pages; `reload` refetches it.
#[derive(Clone, Copy)]
struct AdminData {
    overview: RwSignal<Option<AdminOverview>>,
    error: RwSignal<Option<String>>,
    version: RwSignal<u64>,
}

impl AdminData {
    fn reload(&self) {
        self.version.update(|v| *v += 1);
        ctx().refresh_me();
    }
    fn inbox(&self, slug: &str) -> Option<AdminInbox> {
        self.overview.with(|o| o.as_ref().and_then(|o| o.inboxes.iter().find(|i| i.slug == slug || i.id == slug).cloned()))
    }
}

fn data() -> AdminData {
    expect_context::<AdminData>()
}

type Fut<T> = Pin<Box<dyn Future<Output = api::ApiResult<T>>>>;

/// Runs an admin call, toasts the outcome and reloads the overview.
fn run<T: 'static>(fut: Fut<T>, ok: &'static str, after: impl FnOnce(T) + 'static) {
    let ctx = ctx();
    let d = data();
    spawn_local(async move {
        match fut.await {
            Ok(v) => {
                ctx.toast(ok, None);
                d.reload();
                after(v);
            }
            Err(e) => ctx.error(&e),
        }
    });
}

#[component]
pub fn AdminShell() -> impl IntoView {
    let ctx = ctx();
    let d = AdminData { overview: RwSignal::new(None), error: RwSignal::new(None), version: RwSignal::new(0) };
    provide_context(d);
    Effect::new(move |_| {
        let _ = d.version.get();
        spawn_local(async move {
            match api::get::<AdminOverview>("/admin/overview").await {
                Ok(o) => {
                    d.overview.set(Some(o));
                    d.error.set(None);
                }
                Err(e) => d.error.set(Some(e.message)),
            }
        });
    });
    let pathname = use_location().pathname;
    let is_admin = move || ctx.me.with(|m| m.as_ref().map(|m| m.is_admin).unwrap_or(false));
    let link = move |href: &'static str, glyph: &'static str, label: &'static str| {
        view! {
            <A href=href attr:class=move || {
                let p = pathname.get();
                let active = p == href || (href == "/admin/mailboxes" && (p == "/admin" || p.starts_with("/admin/mailboxes")));
                if active { "nav-button active" } else { "nav-button" }
            }>
                <i inner_html=icon(glyph)></i><span>{label}</span>
            </A>
        }
    };
    view! {
        <Title text="Admin — PoPosta"/>
        <div class="shell admin-shell">
            <aside class="sidebar" aria-label="Admin">
                <div class="brand"><span class="brand-icon" inner_html=util::LOGO></span><span>"PoPosta"</span><span class="admin-badge">"Admin"</span></div>
                <a class="nav-button back-link" href="/"><i inner_html=icon("back")></i><span>"Back to mail"</span></a>
                <nav>
                    {link("/admin/mailboxes", "inbox", "Mailboxes")}
                    <Show when=is_admin>
                        {link("/admin/users", "users", "Users")}
                        {link("/admin/domains", "globe", "Domains")}
                        {link("/admin/system", "server", "System settings")}
                        {link("/admin/audit", "list", "Audit log")}
                    </Show>
                </nav>
            </aside>
            <main class="admin">
                {move || d.error.get().map(|e| view! { <div class="empty">{e}</div> })}
                <Outlet/>
            </main>
        </div>
        <AdminToasts/>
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

// ---------------------------------------------------------------------------
// Mailboxes
// ---------------------------------------------------------------------------

#[component]
pub fn Mailboxes() -> impl IntoView {
    let ctx = ctx();
    let d = data();
    let is_admin = move || ctx.me.with(|m| m.as_ref().map(|m| m.is_admin).unwrap_or(false));
    view! {
        <div class="admin-body">
            <div class="page-head">
                <h1>"Mailboxes"</h1>
                <Show when=is_admin>
                    <A href="/admin/mailboxes/new" attr:class="primary"><i inner_html=icon("plus")></i>"New mailbox"</A>
                </Show>
            </div>
            <div class="card list-card">
                {move || d.overview.get().map(|o| o.inboxes.into_iter().map(|i| {
                    let members = i.members.iter().filter(|m| !m.pending).count();
                    let pending = i.members.iter().filter(|m| m.pending).count();
                    view! {
                        <div class="list-row">
                            <MailboxMark mark=poposta_core::display::initials(&i.display_name) icon=i.icon.clone()/>
                            <span class="menu-copy">
                                <b>{i.display_name.clone()}</b>
                                <small>{std::iter::once(i.address.clone()).chain(i.aliases.iter().cloned()).collect::<Vec<_>>().join(", ")}</small>
                            </span>
                            <span class="muted">{format!("{members} member{}{}", if members == 1 { "" } else { "s" }, if pending > 0 { format!(", {pending} invited") } else { String::new() })}</span>
                            <A href=format!("/admin/mailboxes/{}", i.slug) attr:class="icon-text">"Manage"</A>
                        </div>
                    }
                }).collect_view())}
            </div>
        </div>
    }
}

#[component]
pub fn NewMailbox() -> impl IntoView {
    let d = data();
    let navigate = use_navigate();
    let local = RwSignal::new(String::new());
    let domain = RwSignal::new(String::new());
    let name = RwSignal::new(String::new());
    let sig = RwSignal::new("Best regards,\n{{name}}\n{{inbox}}".to_string());
    let busy = RwSignal::new(false);
    let domains = move || d.overview.with(|o| o.as_ref().map(|o| o.domains.clone()).unwrap_or_default());
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let dom = if domain.get_untracked().is_empty() { domains().first().cloned().unwrap_or_default() } else { domain.get_untracked() };
        let req = CreateInboxRequest {
            local_part: local.get_untracked(),
            domain: dom,
            display_name: name.get_untracked(),
            signature_name: "Default".into(),
            signature_body: sig.get_untracked(),
        };
        busy.set(true);
        let navigate = navigate.clone();
        let fut: Fut<AdminInbox> = Box::pin(async move { api::post::<_, AdminInbox>("/admin/inboxes", &req).await });
        let done = move |i: AdminInbox| navigate(&format!("/admin/mailboxes/{}", i.slug), Default::default());
        run(fut, "Mailbox created", done);
        util::after(1500, move || busy.set(false));
    };
    view! {
        <div class="admin-body">
            <div class="page-head"><h1>"New mailbox"</h1></div>
            <form class="card form-grid" on:submit=submit>
                <p class="hint">"Creates the group inbox in Stalwart, gives PoPosta's service account access and makes you its Manager. Add people afterwards."</p>
                <label>"Address"
                    <div class="address-input">
                        <input required=true placeholder="sales" prop:value=move || local.get() on:input=move |ev| local.set(event_target_value(&ev))/>
                        <span>"@"</span>
                        <select on:change=move |ev| domain.set(event_target_value(&ev))>
                            {move || domains().into_iter().map(|d| view! { <option value=d.clone()>{d.clone()}</option> }).collect_view()}
                        </select>
                    </div>
                </label>
                <label>"Display name"<input required=true placeholder="Sales" prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev))/></label>
                <label>"First shared signature"<textarea prop:value=move || sig.get() on:input=move |ev| sig.set(event_target_value(&ev))></textarea></label>
                <div class="dialog-actions">
                    <button class="primary" type="submit" prop:disabled=move || busy.get()>{move || if busy.get() { "Creating…" } else { "Create mailbox" }}</button>
                    <A href="/admin/mailboxes" attr:class="icon-text">"Cancel"</A>
                </div>
            </form>
        </div>
    }
}

#[component]
pub fn ManageMailbox() -> impl IntoView {
    let d = data();
    let params = use_params_map();
    let slug = Memo::new(move |_| params.read().get("slug").unwrap_or_default());
    view! {
        {move || {
            let s = slug.get();
            match d.inbox(&s) {
                Some(i) => view! { <ManageBody inbox=i/> }.into_any(),
                None if d.overview.with(|o| o.is_some()) => view! {
                    <div class="admin-body"><div class="empty">"Mailbox not found, or you can't manage it."</div></div>
                }.into_any(),
                None => view! { <div class="admin-body"><div class="empty">"Loading…"</div></div> }.into_any(),
            }
        }}
    }
}

#[component]
fn ManageBody(inbox: AdminInbox) -> impl IntoView {
    let ctx = ctx();
    let d = data();
    let navigate = use_navigate();
    let id = StoredValue::new(inbox.id.clone());
    let display = RwSignal::new(inbox.display_name.clone());
    let autolabel = RwSignal::new(inbox.autolabel_mode.clone());
    let alias = RwSignal::new(String::new());
    let invite_emails = RwSignal::new(String::new());
    let invite_role = RwSignal::new(Role::Agent);
    let confirm_delete = RwSignal::new(String::new());
    let is_admin = Memo::new(move |_| ctx.me.with(|m| m.as_ref().map(|m| m.is_admin).unwrap_or(false)));

    let save_settings = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let url = format!("/admin/inboxes/{}", id.get_value());
        let req = InboxSettingsRequest { display_name: display.get_untracked(), autolabel_mode: autolabel.get_untracked() };
        run(Box::pin(async move { api::put::<_, AdminInbox>(&url, &req).await }), "Settings saved", |_| {});
    };
    let add_alias = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let url = format!("/admin/inboxes/{}/aliases", id.get_value());
        let req = AliasRequest { address: alias.get_untracked() };
        alias.set(String::new());
        run(Box::pin(async move { api::post::<_, AdminInbox>(&url, &req).await }), "Alias added", |_| {});
    };
    let invite = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let emails: Vec<String> = invite_emails
            .get_untracked()
            .split([',', ';', '\n', ' '])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if emails.is_empty() {
            return;
        }
        let url = format!("/admin/inboxes/{}/invites", id.get_value());
        let req = InviteRequest { emails, role: invite_role.get_untracked() };
        invite_emails.set(String::new());
        run(Box::pin(async move { api::post::<_, AdminInbox>(&url, &req).await }), "People added", |_| {});
    };
    let set_role = move |email: String, role: Option<Role>| {
        if role.is_none() && !util::confirm(&format!("Remove {email} from this mailbox? Access ends immediately.")) {
            return;
        }
        let url = format!("/admin/inboxes/{}/members", id.get_value());
        let req = RoleChange { email, role };
        run(
            Box::pin(async move { api::put::<_, AdminInbox>(&url, &req).await }),
            if role.is_some() { "Role updated" } else { "Member removed" },
            |_| {},
        );
    };
    let address = inbox.address.clone();
    let delete = move |_| {
        let url = format!("/admin/inboxes/{}", id.get_value());
        let navigate = navigate.clone();
        run(
            Box::pin(async move { api::delete::<ActionResult>(&url).await }),
            "Mailbox deleted",
            move |_| navigate("/admin/mailboxes", Default::default()),
        );
    };
    let users = move || d.overview.with(|o| o.as_ref().map(|o| o.users.clone()).unwrap_or_default());
    let datalist_id = format!("users-{}", inbox.slug);
    let address_for_check = address.clone();
    let icon_id = inbox.id.clone();
    let icon_mark = poposta_core::display::initials(&inbox.display_name);
    let icon_src = inbox.icon.clone();

    view! {
        <div class="admin-body">
            <A href="/admin/mailboxes" attr:class="back-crumb"><i inner_html=icon("back")></i>"All mailboxes"</A>
            <div class="page-head">
                <MailboxMark mark=poposta_core::display::initials(&inbox.display_name) icon=inbox.icon.clone() big=true/>
                <div><h1>{inbox.display_name.clone()}</h1><small>{inbox.address.clone()}</small></div>
                <A href=format!("/i/{}/inbox", inbox.slug) attr:class="icon-text">"Open mailbox"</A>
            </div>

            <Show when=move || is_admin.get()>
                <IconCard inbox_id=icon_id.clone() mark=icon_mark.clone() current_icon=icon_src.clone()/>
            </Show>

            <section class="card">
                <h2>"General"</h2>
                <form class="inline-form" on:submit=save_settings>
                    <label>"Display name"<input prop:value=move || display.get() on:input=move |ev| display.set(event_target_value(&ev))/></label>
                    <label>"Plus-address labels"
                        <select on:change=move |ev| autolabel.set(event_target_value(&ev))>
                            <option value="existing" selected=inbox.autolabel_mode != "create">"Only existing labels"</option>
                            <option value="create" selected=inbox.autolabel_mode == "create">"Create missing labels (max 200)"</option>
                        </select>
                    </label>
                    <button class="primary" type="submit">"Save"</button>
                </form>
                <p class="hint">{format!("Mail to {}+anything@… lands here and gets the label “anything” when it exists.", inbox.slug)}</p>
            </section>

            <section class="card">
                <h2>"Addresses"</h2>
                <ul class="chips">
                    <li class="chip primary-chip">{inbox.address.clone()}</li>
                    {inbox.aliases.iter().map(|a| {
                        let a2 = a.clone();
                        view! {
                            <li class="chip">{a.clone()}
                                {move || is_admin.get().then(|| { let a2 = a2.clone(); view! {
                                    <button class="tag-x" aria-label="Remove alias" on:click=move |_| {
                                        let url = format!("/admin/inboxes/{}/aliases/{}", id.get_value(), api::enc(&a2));
                                        run(Box::pin(async move { api::delete::<AdminInbox>(&url).await }), "Alias removed", |_| {});
                                    }>"×"</button>
                                }})}
                            </li>
                        }
                    }).collect_view()}
                </ul>
                <Show when=move || is_admin.get()>
                    <form class="inline-form" on:submit=add_alias>
                        <input type="email" placeholder="alias@domain" prop:value=move || alias.get() on:input=move |ev| alias.set(event_target_value(&ev))/>
                        <button class="icon-text" type="submit">"Add alias"</button>
                    </form>
                </Show>
            </section>

            <section class="card">
                <h2>"Members"</h2>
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
                    <datalist id=datalist_id>{move || users().into_iter().map(|u| view! { <option value=u.email.clone()>{u.name.clone()}</option> }).collect_view()}</datalist>
                    <select on:change=move |ev| invite_role.set(Role::parse(&event_target_value(&ev)).unwrap_or(Role::Agent))>
                        <option value="viewer">"Viewer"</option>
                        <option value="agent" selected=true>"Agent"</option>
                        <option value="manager">"Manager"</option>
                    </select>
                    <button class="primary" type="submit">"Add"</button>
                </form>
                <RolesHelp/>
            </section>

            <section class="card">
                <h2>"Signatures"</h2>
                <SignatureSettings inbox=inbox.id.clone()/>
            </section>

            <Show when=move || is_admin.get()>
                <section class="card danger-zone">
                    <h2>"Delete mailbox"</h2>
                    <p class="hint">"Removes the group inbox from Stalwart together with all its mail, and every membership. This cannot be undone."</p>
                    <div class="inline-form">
                        <input placeholder=format!("Type {address} to confirm") prop:value=move || confirm_delete.get()
                            on:input=move |ev| confirm_delete.set(event_target_value(&ev))/>
                        <button class="icon-text danger" prop:disabled={ let chk = address_for_check.clone(); move || confirm_delete.get().trim() != chk } on:click=delete.clone()>"Delete mailbox"</button>
                    </div>
                </section>
            </Show>
        </div>
    }
}

// ---------------------------------------------------------------------------
// Users
// ---------------------------------------------------------------------------

#[component]
pub fn Users() -> impl IntoView {
    let ctx = ctx();
    let d = data();
    let rows = RwSignal::new(None::<Vec<AdminUser>>);
    let version = RwSignal::new(0u64);
    Effect::new(move |_| {
        let _ = version.get();
        spawn_local(async move {
            match api::get::<Vec<AdminUser>>("/admin/users").await {
                Ok(r) => rows.set(Some(r)),
                Err(e) => ctx.error(&e),
            }
        });
    });
    let me = ctx.me_id();
    let act = move |fut: Fut<ActionResult>| {
        spawn_local(async move {
            match fut.await {
                Ok(r) => {
                    ctx.toast(r.message, None);
                    version.update(|v| *v += 1);
                    ctx.refresh_me();
                    d.reload();
                }
                Err(e) => ctx.error(&e),
            }
        });
    };

    // Invite: one email, chosen mailboxes, one role.
    let email = RwSignal::new(String::new());
    let role = RwSignal::new(Role::Agent);
    let picked = RwSignal::new(Vec::<String>::new());
    let invite = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let req = AdminInviteRequest { email: email.get_untracked(), inbox_ids: picked.get_untracked(), role: role.get_untracked() };
        email.set(String::new());
        picked.set(vec![]);
        act(Box::pin(async move { api::post::<_, ActionResult>("/admin/invites", &req).await }));
    };
    // People invited but not signed in yet, from the mailbox overview.
    let pending = move || {
        d.overview.with(|o| {
            let mut out: Vec<(String, Vec<String>)> = Vec::new();
            for i in o.iter().flat_map(|o| o.inboxes.iter()) {
                for m in i.members.iter().filter(|m| m.pending) {
                    let label = format!("{} · {}", i.display_name, m.role.label());
                    match out.iter_mut().find(|(e, _)| *e == m.email) {
                        Some((_, v)) => v.push(label),
                        None => out.push((m.email.clone(), vec![label])),
                    }
                }
            }
            out
        })
    };

    view! {
        <div class="admin-body">
            <div class="page-head"><h1>"Users"</h1></div>

            <form class="card form-grid" on:submit=invite>
                <h2>"Invite a person"</h2>
                <p class="hint">"Sign-in goes through your company identity provider, so PoPosta never creates passwords. Invite someone by email: when they first sign in with that verified email, they get these mailboxes. People who already signed in get access immediately."</p>
                <div class="inline-form">
                    <label>"Email"<input type="email" required=true placeholder="name@company.com" prop:value=move || email.get() on:input=move |ev| email.set(event_target_value(&ev))/></label>
                    <label>"Role"
                        <select on:change=move |ev| role.set(Role::parse(&event_target_value(&ev)).unwrap_or(Role::Agent))>
                            <option value="viewer">"Viewer"</option>
                            <option value="agent" selected=true>"Agent"</option>
                            <option value="manager">"Manager"</option>
                        </select>
                    </label>
                </div>
                <div class="checks">
                    {move || d.overview.get().map(|o| o.inboxes.into_iter().map(|i| {
                        let id = i.id.clone();
                        let id2 = i.id.clone();
                        view! {
                            <label class="checkline check-card">
                                <input type="checkbox" prop:checked=move || picked.with(|p| p.contains(&id))
                                    on:change=move |ev| {
                                        let on = event_target_checked(&ev);
                                        let id = id2.clone();
                                        picked.update(|p| { p.retain(|x| *x != id); if on { p.push(id); } });
                                    }/>
                                <MailboxMark mark=poposta_core::display::initials(&i.display_name) icon=i.icon.clone()/>
                                <span class="menu-copy"><b>{i.display_name.clone()}</b><small>{i.address.clone()}</small></span>
                            </label>
                        }
                    }).collect_view())}
                </div>
                <div class="dialog-actions">
                    <button class="primary" type="submit" prop:disabled=move || picked.with(|p| p.is_empty())>"Invite"</button>
                </div>
            </form>

            <section class="card">
                <h2>"People"</h2>
                <div class="table-wrap">
                <table class="members users">
                    <thead><tr><th>"Person"</th><th>"Mailboxes"</th><th>"Last sign-in"</th><th>"Mail-admin"</th><th>"Sessions"</th></tr></thead>
                    <tbody>
                        {move || rows.get().map(|list| list.into_iter().map(|u| {
                            let id = u.person.id.clone();
                            let id2 = u.person.id.clone();
                            let is_me = u.person.id == me;
                            view! {
                                <tr>
                                    <td><span class="person"><span class=format!("avatar av-{}", u.person.color)>{u.person.initials.clone()}</span>
                                        <span><b>{u.person.name.clone()}{is_me.then(|| " (you)")}</b><small>{u.person.email.clone()}</small></span></span></td>
                                    <td><div class="chips">{u.memberships.iter().map(|m| view! {
                                        <A href=format!("/admin/mailboxes/{}", m.inbox_slug) attr:class="chip">{format!("{} · {}", m.inbox_name, m.role.label())}</A>
                                    }).collect_view()}</div></td>
                                    <td class="muted">{u.last_login.map(util::list_time).unwrap_or_else(|| "—".into())}</td>
                                    <td>
                                        <input type="checkbox" aria-label="Mail-admin" prop:checked=u.is_admin on:change=move |ev| {
                                            let on = event_target_checked(&ev);
                                            let url = format!("/admin/users/{id}");
                                            act(Box::pin(async move { api::put::<_, ActionResult>(&url, &AdminUserUpdate { is_admin: on }).await }));
                                        }/>
                                    </td>
                                    <td class="nowrap">
                                        <span class="muted">{u.sessions}</span>
                                        <button class="link small" prop:disabled=u.sessions == 0 title="End every active session of this person"
                                            on:click=move |_| {
                                                if !util::confirm("Sign this person out on every device?") { return; }
                                                let url = format!("/admin/users/{id2}/signout");
                                                act(Box::pin(async move { api::post::<_, ActionResult>(&url, &()).await }));
                                            }>"Sign out"</button>
                                    </td>
                                </tr>
                            }
                        }).collect_view())}
                    </tbody>
                </table>
                </div>
            </section>

            <Show when=move || !pending().is_empty()>
                <section class="card">
                    <h2>"Invited, not signed in yet"</h2>
                    <div class="table-wrap">
                    <table class="members">
                        <tbody>
                            {move || pending().into_iter().map(|(email, boxes)| view! {
                                <tr><td><b>{email}</b></td><td><div class="chips">{boxes.into_iter().map(|b| view! { <span class="chip">{b}</span> }).collect_view()}</div></td></tr>
                            }).collect_view()}
                        </tbody>
                    </table>
                    </div>
                </section>
            </Show>

            <section class="card"><RolesHelp open=true/></section>
        </div>
    }
}

/// What Viewer, Agent, Manager and mail-admin can do.
#[component]
pub fn RolesHelp(#[prop(optional)] open: bool) -> impl IntoView {
    view! {
        <details class="roles-help" open=open>
            <summary><i inner_html=icon("help")></i>"What can each role do?"</summary>
            <table class="kv roles">
                <tr><th>"Viewer"<small>"per mailbox"</small></th>
                    <td>"Reads and searches the mailbox. Has their own read/unread state. Cannot reply, send or change anything shared."</td></tr>
                <tr><th>"Agent"<small>"per mailbox"</small></th>
                    <td>"Everything a Viewer can, plus: reply, send and forward from the mailbox's addresses, shared drafts, labels, archive, spam and trash, star, assign conversations, and edit the shared signatures."</td></tr>
                <tr><th>"Manager"<small>"per mailbox"</small></th>
                    <td>"Everything an Agent can, plus: add and remove people in this mailbox, change their roles, and change the mailbox's display name and plus-address label setting."</td></tr>
                <tr><th>"Mail-admin"<small>"global"</small></th>
                    <td>"Runs PoPosta: creates and deletes mailboxes, adds aliases and domains, sets mailbox icons, manages every membership, grants mail-admin, signs people out, sees system settings and the audit log. A mail-admin reads a mailbox's mail only if they are also a member of it."</td></tr>
            </table>
        </details>
    }
}

/// Mailbox icon: pick any image; it is cropped to a centred square and
/// resized to 128×128 in the browser before upload.
#[component]
fn IconCard(inbox_id: String, mark: String, current_icon: Option<String>) -> impl IntoView {
    let ctx = ctx();
    let id = StoredValue::new(inbox_id);
    let current = RwSignal::new(current_icon);
    let busy = RwSignal::new(false);
    let save = move |data_url: Option<String>| {
        let url = format!("/admin/inboxes/{}/icon", id.get_value());
        let req = IconRequest { data_url: data_url.clone() };
        run(
            Box::pin(async move { api::put::<_, AdminInbox>(&url, &req).await }),
            if data_url.is_some() { "Icon updated" } else { "Icon removed" },
            move |i| current.set(i.icon),
        );
    };
    view! {
        <section class="card">
            <h2>"Icon"</h2>
            <div class="icon-row">
                {move || view! { <MailboxMark mark=mark.clone() icon=current.get() big=true/> }}
                <label class="icon-text file-button">
                    <i inner_html=icon("image")></i>{move || if busy.get() { "Processing…" } else { "Upload image" }}
                    <input type="file" accept="image/*" hidden=true on:change=move |ev| {
                        busy.set(true);
                        spawn_local(async move {
                            match crate::ui::crop_icon_from_input(&ev).await {
                                Ok(Some(data)) => save(Some(data)),
                                Ok(None) => {}
                                Err(e) => ctx.toast(e, None),
                            }
                            busy.set(false);
                        });
                    }/>
                </label>
                <Show when=move || current.with(|c| c.is_some())>
                    <button class="icon-text" on:click=move |_| save(None)>"Remove"</button>
                </Show>
            </div>
            <p class="hint">"Any image works: it is cropped to a square from the centre and resized to 128×128. Shown in the mailbox switcher and lists."</p>
        </section>
    }
}

// ---------------------------------------------------------------------------
// Domains
// ---------------------------------------------------------------------------

#[component]
pub fn Domains() -> impl IntoView {
    let ctx = ctx();
    let rows = RwSignal::new(None::<Vec<DomainInfo>>);
    let version = RwSignal::new(0u64);
    let name = RwSignal::new(String::new());
    let shown = RwSignal::new(None::<String>);
    Effect::new(move |_| {
        let _ = version.get();
        spawn_local(async move {
            match api::get::<Vec<DomainInfo>>("/admin/domains").await {
                Ok(r) => rows.set(Some(r)),
                Err(e) => ctx.error(&e),
            }
        });
    });
    let act = move |fut: Fut<ActionResult>| {
        spawn_local(async move {
            match fut.await {
                Ok(r) => {
                    ctx.toast(r.message, None);
                    version.update(|v| *v += 1);
                    data().reload();
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    let add = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let req = DomainRequest { name: name.get_untracked() };
        name.set(String::new());
        act(Box::pin(async move { api::post::<_, ActionResult>("/admin/domains", &req).await }));
    };
    view! {
        <div class="admin-body">
            <div class="page-head"><h1>"Domains"</h1></div>
            <form class="card form-grid" on:submit=add>
                <h2>"Add a domain"</h2>
                <p class="hint">"Mailboxes and aliases can live on any of these domains. Stalwart creates DKIM keys for a new domain; publish the DNS records it lists before moving mail over."</p>
                <div class="inline-form">
                    <input required=true placeholder="example.com" prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev))/>
                    <button class="primary" type="submit">"Add domain"</button>
                </div>
            </form>
            {move || rows.get().map(|list| list.into_iter().map(|dm| {
                let n1 = dm.name.clone();
                let n2 = dm.name.clone();
                let n3 = dm.name.clone();
                let zone = dm.dns_zone.clone();
                let zone_copy = dm.dns_zone.clone();
                let in_use = !dm.addresses.is_empty();
                view! {
                    <section class="card">
                        <div class="page-head">
                            <i class="domain-icon" inner_html=icon("globe")></i>
                            <div><h2>{dm.name.clone()}</h2>
                                <small>{format!("{} · plus addressing {}", if dm.enabled { "enabled" } else { "disabled" }, if dm.sub_addressing { "on" } else { "off" })}</small></div>
                            <div class="row-actions">
                                <button class="icon-text" on:click=move |_| shown.update(|s| *s = if s.as_deref() == Some(n1.as_str()) { None } else { Some(n1.clone()) })>
                                    {move || if shown.get().as_deref() == Some(n2.as_str()) { "Hide DNS records" } else { "DNS records" }}
                                </button>
                                <button class="icon-text danger" prop:disabled=in_use
                                    title=if in_use { "Remove its mailboxes and aliases first" } else { "Delete this domain" }
                                    on:click=move |_| {
                                        if !util::confirm(&format!("Delete {n3}? Its DKIM keys are removed too.")) { return; }
                                        let url = format!("/admin/domains/{}", api::enc(&n3));
                                        act(Box::pin(async move { api::delete::<ActionResult>(&url).await }));
                                    }>"Delete"</button>
                            </div>
                        </div>
                        <ul class="chips">
                            {if dm.addresses.is_empty() {
                                view! { <li class="muted">"No mailboxes or aliases yet"</li> }.into_any()
                            } else {
                                dm.addresses.iter().map(|a| view! { <li class="chip">{a.clone()}</li> }).collect_view().into_any()
                            }}
                        </ul>
                        <Show when={ let n = dm.name.clone(); move || shown.get().as_deref() == Some(n.as_str()) }>
                            <div class="dns">
                                <div class="dns-head">
                                    <span class="hint">"Publish these records at your DNS provider (MX, SPF, DKIM, DMARC, MTA-STS, TLS reporting, autoconfig)."</span>
                                    <button class="icon-text" on:click={ let z = zone_copy.clone(); move |_| { crate::ui::copy_text(&z); ctx.toast("DNS records copied", None); } }>"Copy"</button>
                                </div>
                                <pre class="zone">{zone.clone()}</pre>
                            </div>
                        </Show>
                    </section>
                }
            }).collect_view())}
        </div>
    }
}

// ---------------------------------------------------------------------------
// System settings
// ---------------------------------------------------------------------------

#[component]
pub fn System() -> impl IntoView {
    let ctx = ctx();
    let info = RwSignal::new(None::<SystemInfo>);
    // Effects only run in the browser; fetching in the body would run during SSR.
    Effect::new(move |_| {
        spawn_local(async move {
            match api::get::<SystemInfo>("/admin/system").await {
                Ok(i) => info.set(Some(i)),
                Err(e) => ctx.error(&e),
            }
        });
    });
    let row = |k: &'static str, v: String| view! { <tr><th>{k}</th><td>{v}</td></tr> };
    view! {
        <div class="admin-body">
            <div class="page-head"><h1>"System settings"</h1></div>
            {move || info.get().map(|i| view! {
                <section class="card">
                    <h2>"Mail engine"</h2>
                    <table class="kv">
                        {row("Stalwart", format!("{} — {}", i.stalwart_url, if i.stalwart_ok { "reachable" } else { "NOT reachable" }))}
                        {row("Mail domains", i.domains.join(", "))}
                        {row("Messages indexed", i.messages.to_string())}
                    </table>
                </section>
                <section class="card">
                    <h2>"Single sign-on (OIDC)"</h2>
                    <table class="kv">
                        {row("Issuer", i.oidc_issuer.clone())}
                        {row("Client ID", i.oidc_client_id.clone())}
                        {row("Redirect URI", i.oidc_redirect_uri.clone())}
                        {row("Scopes", i.oidc_scopes.clone())}
                        {row("First mail-admin", i.first_admin.clone())}
                        {row("Public URL", i.public_url.clone())}
                    </table>
                    <details class="roles-help">
                        <summary><i inner_html=icon("help")></i>"Connect Zitadel (or another OIDC provider)"</summary>
                        <ol class="steps">
                            <li>"In Zitadel, open your project and add an application of type "<b>"Web"</b>", authentication method "<b>"Code"</b>" (PKCE with a client secret)."</li>
                            <li>"Redirect URI: "<code>{i.oidc_redirect_uri.clone()}</code></li>
                            <li>"Turn on "<b>"Refresh token"</b>" and "<b>"User info inside ID token"</b>", so PoPosta gets email, verified-email and name."</li>
                            <li>"Set MFA and password policies in Zitadel; PoPosta follows them."</li>
                            <li>"On the server, put the values in "<code>"poposta.env"</code>": "<code>"OIDC_ISSUER"</code>" (your Zitadel URL), "<code>"OIDC_CLIENT_ID"</code>", "<code>"OIDC_CLIENT_SECRET"</code>", then restart PoPosta."</li>
                        </ol>
                        <p class="hint">"These live in server configuration rather than this page on purpose: a wrong value here would lock everyone out. People are keyed by issuer + subject; after a provider change they are re-linked by verified email on first sign-in."</p>
                    </details>
                </section>
                <section class="card">
                    <h2>"Usage"</h2>
                    <table class="kv">
                        {row("Users", i.users.to_string())}
                        {row("Mailboxes", i.inboxes.to_string())}
                        {row("Pending invitations", i.pending_invites.to_string())}
                        {row("PoPosta version", i.version.clone())}
                    </table>
                </section>
            })}
        </div>
    }
}

// ---------------------------------------------------------------------------
// Audit log
// ---------------------------------------------------------------------------

#[component]
pub fn AuditLog() -> impl IntoView {
    let ctx = ctx();
    let rows = RwSignal::new(Vec::<AuditEntry>::new());
    Effect::new(move |_| {
        spawn_local(async move {
            match api::get::<Vec<AuditEntry>>("/admin/audit?limit=300").await {
                Ok(r) => rows.set(r),
                Err(e) => ctx.error(&e),
            }
        });
    });
    view! {
        <div class="admin-body">
            <div class="page-head"><h1>"Audit log"</h1></div>
            <p class="hint">"Append-only. Sends, deletes, membership and signature changes, and every thread action, from every client."</p>
            <section class="card">
                <table class="audit">
                    <thead><tr><th>"When"</th><th>"Who"</th><th>"Mailbox"</th><th>"Action"</th><th>"Detail"</th><th>"Via"</th></tr></thead>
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

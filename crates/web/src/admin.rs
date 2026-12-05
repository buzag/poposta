//! Admin area: its own screen with a left nav — Mailboxes (list, new,
//! manage), Users, System settings and the audit log.

use crate::api;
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
    /// A bot key just made: shown once, then gone for good.
    bot_key: RwSignal<Option<BotKeyIssued>>,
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
    let d = AdminData { overview: RwSignal::new(None), error: RwSignal::new(None), version: RwSignal::new(0), bot_key: RwSignal::new(None) };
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
    // A new bot key is shown once: leaving the page drops it for good.
    Effect::new(move |prev: Option<String>| {
        let p = pathname.get();
        if prev.is_some_and(|q| q != p) {
            d.bot_key.set(None);
        }
        p
    });
    // Phones: the sidebar is a drawer behind the menu button, closed again
    // whenever a page is picked.
    let menu_open = RwSignal::new(false);
    Effect::new(move |_| {
        let _ = pathname.get();
        menu_open.set(false);
    });
    let is_admin = move || ctx.me.with(|m| m.as_ref().map(|m| m.is_admin).unwrap_or(false));
    let link = move |href: &'static str, glyph: &'static str, label: &'static str| {
        view! {
            <A href=href attr:class=move || {
                let p = pathname.get();
                let active = p == href || p.starts_with(&format!("{href}/")) || (href == "/admin/mailboxes" && (p == "/admin" || p == "/admin/domains" || p.starts_with("/admin/bots/")));
                if active { "nav-button active" } else { "nav-button" }
            }>
                <i inner_html=icon(glyph)></i><span>{label}</span>
            </A>
        }
    };
    view! {
        <Title text="Admin — PoPosta"/>
        <div class="shell admin-shell" class:menu-open=move || menu_open.get()>
            <aside class="sidebar" id="admin-nav" aria-label="Admin">
                <div class="brand"><span class="brand-icon" inner_html=util::LOGO></span><span>"PoPosta"</span><span class="admin-badge">"Admin"</span></div>
                <a class="nav-button back-link" href="/"><i inner_html=icon("back")></i><span>"Back to mail"</span></a>
                <nav>
                    {link("/admin/mailboxes", "inbox", "Mailboxes")}
                    <Show when=is_admin>
                        {link("/admin/users", "users", "Users")}
                        {link("/admin/system", "server", "System settings")}
                        {link("/admin/diagnostics", "activity", "Diagnostics")}
                        {link("/admin/audit", "list", "Audit log")}
                    </Show>
                </nav>
            </aside>
            <Show when=move || menu_open.get()>
                <div class="menu-scrim" on:click=move |_| menu_open.set(false)></div>
            </Show>
            <main class="admin">
                <header class="topbar admin-topbar">
                    <button class="icon mobile-menu" aria-label="Menu" aria-controls="admin-nav" aria-expanded=move || menu_open.get().to_string()
                        on:click=move |_| menu_open.update(|m| *m = !*m)><i inner_html=icon("menu")></i></button>
                    <a class="brand admin-brand" href="/admin"><span class="brand-icon" inner_html=util::LOGO></span><span>"PoPosta"</span><span class="admin-badge">"Admin"</span></a>
                </header>
                {move || d.error.get().map(|e| view! { <div class="empty">{e}</div> })}
                <Outlet/>
            </main>
        </div>
        <AdminToasts/>
        <crate::dialogs::ConfirmHost/>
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

const DEFAULT_SIGNATURE: &str = "Best regards,\n{{name}}\n{{inbox}}";

/// Mailboxes grouped by domain, with every domain feature (add, DNS
/// records, delete) and "New mailbox" per domain.
#[component]
pub fn Mailboxes() -> impl IntoView {
    let ctx = ctx();
    let d = data();
    let is_admin = Memo::new(move |_| ctx.me.with(|m| m.as_ref().map(|m| m.is_admin).unwrap_or(false)));
    let domains = RwSignal::new(None::<Vec<DomainInfo>>);
    let dversion = RwSignal::new(0u64);
    Effect::new(move |_| {
        let _ = (dversion.get(), d.version.get());
        if !is_admin.get() {
            return;
        }
        spawn_local(async move {
            match api::get::<Vec<DomainInfo>>("/admin/domains").await {
                Ok(r) => domains.set(Some(r)),
                Err(e) => ctx.error(&e),
            }
        });
    });
    let changed = Callback::new(move |_: ()| {
        dversion.update(|v| *v += 1);
        d.reload();
    });

    let adding = RwSignal::new(false);
    let new_domain = RwSignal::new(String::new());
    let add_domain = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let req = DomainRequest { name: new_domain.get_untracked().trim().to_lowercase() };
        spawn_local(async move {
            match api::post::<_, ActionResult>("/admin/domains", &req).await {
                Ok(r) => {
                    ctx.toast(r.message, None);
                    new_domain.set(String::new());
                    adding.set(false);
                    changed.run(());
                }
                Err(e) => ctx.error(&e),
            }
        });
    };

    // Domains that exist in Stalwart (admins) plus the domains of the
    // mailboxes we can see, each with its mailboxes sorted by address.
    let groups = move || {
        let mut groups = by_domain(d.overview.get().map(|o| o.inboxes).unwrap_or_default());
        let infos = domains.get().unwrap_or_default();
        for dm in &infos {
            let n = dm.name.to_lowercase();
            if !groups.iter().any(|(g, _)| *g == n) {
                groups.push((n, vec![]));
            }
        }
        groups.sort_by(|a, b| a.0.cmp(&b.0));
        groups
            .into_iter()
            .map(|(name, list)| {
                let info = infos.iter().find(|x| x.name.eq_ignore_ascii_case(&name)).cloned();
                (name, list, info)
            })
            .collect::<Vec<_>>()
    };

    view! {
        <div class="admin-body">
            <div class="page-head">
                <h1>"Mailboxes"</h1>
                <span class="muted">"grouped by domain"</span>
                <Show when=move || is_admin.get()>
                    <button class="icon-text" on:click=move |_| adding.update(|a| *a = !*a)><i inner_html=icon("plus")></i>"Add domain"</button>
                </Show>
            </div>
            <Show when=move || adding.get()>
                <form class="card form-grid" on:submit=add_domain>
                    <h2>"Add a domain"</h2>
                    <p class="hint">"Mailboxes and aliases can live on any of your domains. Stalwart creates DKIM keys for a new domain; publish the DNS records it lists before moving mail over."</p>
                    <div class="inline-form">
                        <input required=true autofocus=true placeholder="example.com" prop:value=move || new_domain.get() on:input=move |ev| new_domain.set(event_target_value(&ev))/>
                        <button class="primary" type="submit">"Add domain"</button>
                        <button class="icon-text" type="button" on:click=move |_| adding.set(false)>"Cancel"</button>
                    </div>
                </form>
            </Show>
            {move || groups().into_iter().map(|(name, list, info)| view! {
                <DomainSection name inboxes=list info is_admin on_change=changed/>
            }).collect_view()}
        </div>
    }
}

#[component]
fn DomainSection(name: String, inboxes: Vec<AdminInbox>, info: Option<DomainInfo>, is_admin: Memo<bool>, on_change: Callback<()>) -> impl IntoView {
    let ctx = ctx();
    let d = data();
    let navigate = use_navigate();
    let domain = StoredValue::new(name.clone());
    let show_dns = RwSignal::new(false);
    let creating = RwSignal::new(false);
    let local = RwSignal::new(String::new());
    let display = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let create = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let req = CreateInboxRequest {
            local_part: local.get_untracked().trim().to_lowercase(),
            domain: domain.get_value(),
            display_name: display.get_untracked().trim().to_string(),
            signature_name: "Default".into(),
            signature_body: DEFAULT_SIGNATURE.into(),
        };
        busy.set(true);
        let navigate = navigate.clone();
        spawn_local(async move {
            match api::post::<_, AdminInbox>("/admin/inboxes", &req).await {
                Ok(i) => {
                    ctx.toast("Mailbox created", None);
                    d.reload();
                    navigate(&format!("/admin/mailboxes/{}", i.slug), Default::default());
                }
                Err(e) => {
                    busy.set(false);
                    ctx.error(&e);
                }
            }
        });
    };
    let in_use = !inboxes.is_empty() || info.as_ref().is_some_and(|i| !i.addresses.is_empty());
    let delete_domain = move |_| {
        let n = domain.get_value();
        ctx.ask(format!("Delete {n}?"), "Its DKIM keys are removed from Stalwart too. This cannot be undone.", "Delete domain", move || {
            let url = format!("/admin/domains/{}", api::enc(&domain.get_value()));
            spawn_local(async move {
                match api::delete::<ActionResult>(&url).await {
                    Ok(r) => {
                        ctx.toast(r.message, None);
                        on_change.run(());
                    }
                    Err(e) => ctx.error(&e),
                }
            });
        });
    };
    let count = inboxes.len();
    let aliases_here = info.as_ref().map(|i| i.addresses.len().saturating_sub(count)).unwrap_or(0);
    let status = {
        let mut parts = vec![format!("{count} mailbox{}", if count == 1 { "" } else { "es" })];
        if aliases_here > 0 {
            parts.push(format!("{aliases_here} alias{}", if aliases_here == 1 { "" } else { "es" }));
        }
        if let Some(i) = &info {
            if !i.enabled {
                parts.push("disabled".into());
            }
            parts.push(format!("plus addressing {}", if i.sub_addressing { "on" } else { "off" }));
        }
        parts.join(" · ")
    };
    let zone = info.as_ref().map(|i| i.dns_zone.clone()).unwrap_or_default();
    let zone_copy = zone.clone();
    let has_info = info.is_some();

    view! {
        <section class="card domain-card">
            <div class="domain-head">
                <i class="domain-icon" inner_html=icon("globe")></i>
                <div class="domain-title"><h2>{name.clone()}</h2><small class="muted">{status}</small></div>
                <Show when=move || is_admin.get()>
                    <div class="head-actions">
                        <Show when=move || has_info>
                            <button class="icon-text" on:click=move |_| show_dns.update(|s| *s = !*s)>
                                {move || if show_dns.get() { "Hide DNS records" } else { "DNS records" }}
                            </button>
                        </Show>
                        <button class="icon-text" on:click=move |_| creating.update(|c| *c = !*c)><i inner_html=icon("plus")></i>"New mailbox"</button>
                        <Show when=move || has_info>
                            <button class="icon danger" prop:disabled=in_use aria-label="Delete domain"
                                data-tip=if in_use { "Remove its mailboxes and aliases first" } else { "Delete this domain" }
                                on:click=delete_domain><i inner_html=icon("trash")></i></button>
                        </Show>
                    </div>
                </Show>
            </div>
            <Show when=move || creating.get()>
                <form class="new-mailbox" on:submit=create.clone()>
                    <label>"Display name"<input required=true autofocus=true placeholder="Sales" prop:value=move || display.get() on:input=move |ev| display.set(event_target_value(&ev))/></label>
                    <label>"Email address"
                        <span class="address-input">
                            <input required=true placeholder="sales" prop:value=move || local.get() on:input=move |ev| local.set(event_target_value(&ev))/>
                            <span class="muted">{format!("@{}", domain.get_value())}</span>
                        </span>
                    </label>
                    <div class="new-mailbox-actions">
                        <button class="primary" type="submit" prop:disabled=move || busy.get()>{move || if busy.get() { "Creating…" } else { "Create mailbox" }}</button>
                        <button class="icon-text" type="button" on:click=move |_| creating.set(false)>"Cancel"</button>
                    </div>
                    <small class="hint">"Starts with a default signature and you as its Manager. Add people, addresses and edit the signature on the mailbox's page."</small>
                </form>
            </Show>
            {if inboxes.is_empty() {
                view! { <p class="muted empty-domain">"No mailboxes on this domain yet."</p> }.into_any()
            } else {
                view! {
                    <div class="list-card">
                        {inboxes.into_iter().map(|i| {
                            let members = i.members.iter().filter(|m| !m.pending).count();
                            let pending = i.members.iter().filter(|m| m.pending).count();
                            view! {
                                <A href=format!("/admin/mailboxes/{}", i.slug) attr:class="list-row">
                                    <MailboxMark mark=poposta_core::display::initials(&i.display_name) icon=i.icon.clone()/>
                                    <span class="menu-copy">
                                        <b>{i.display_name.clone()}</b>
                                        <small>{std::iter::once(i.address.clone()).chain(i.aliases.iter().map(|a| a.address.clone())).collect::<Vec<_>>().join(", ")}</small>
                                    </span>
                                    <span class="muted">{format!("{members} member{}{}", if members == 1 { "" } else { "s" }, if pending > 0 { format!(", {pending} invited") } else { String::new() })}</span>
                                    <i class="row-chev" inner_html=icon("chevron")></i>
                                </A>
                            }
                        }).collect_view()}
                    </div>
                }.into_any()
            }}
            <Show when=move || show_dns.get()>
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
                None => view! { <div class="admin-body"><div class="loading-state"><span class="spinner"></span>"Loading…"</div></div> }.into_any(),
            }
        }}
    }
}

#[component]
fn ManageBody(inbox: AdminInbox) -> impl IntoView {
    let ctx = ctx();
    let navigate = use_navigate();
    let id = StoredValue::new(inbox.id.clone());
    let is_admin = Memo::new(move |_| ctx.me.with(|m| m.as_ref().map(|m| m.is_admin).unwrap_or(false)));
    let display = RwSignal::new(inbox.display_name.clone());
    let editing_name = RwSignal::new(false);
    let autolabel_on = RwSignal::new(inbox.autolabel_mode == "create");
    let alias = RwSignal::new(String::new());
    let alias_name = RwSignal::new(String::new());
    let alias_domain = StoredValue::new(inbox.address.rsplit_once('@').map(|(_, d)| d.to_string()).unwrap_or_default());
    let invite_emails = RwSignal::new(String::new());
    let invite_role = RwSignal::new(Role::User);
    let signature_body = RwSignal::new(inbox.signature.clone());
    let confirm_delete = RwSignal::new(String::new());
    let keep_stalwart = RwSignal::new(false);
    let icon_src = RwSignal::new(inbox.icon.clone());
    let icon_busy = RwSignal::new(false);
    let slug = inbox.slug.clone();

    let save_settings = move |msg: &'static str| {
        let url = format!("/admin/inboxes/{}", id.get_value());
        let req = InboxSettingsRequest {
            display_name: display.get_untracked(),
            autolabel_mode: if autolabel_on.get_untracked() { "create".into() } else { "existing".into() },
        };
        run(Box::pin(async move { api::put::<_, AdminInbox>(&url, &req).await }), msg, |_| {});
    };
    let original_name = StoredValue::new(inbox.display_name.clone());
    let finish_rename = move || {
        editing_name.set(false);
        let name = display.get_untracked();
        if name.trim().is_empty() {
            display.set(original_name.get_value());
        } else if name != original_name.get_value() {
            original_name.set_value(name);
            save_settings("Mailbox renamed");
        }
    };
    let set_icon = move |data_url: Option<String>| {
        let url = format!("/admin/inboxes/{}/icon", id.get_value());
        let removing = data_url.is_none();
        let req = IconRequest { data_url };
        run(
            Box::pin(async move { api::put::<_, AdminInbox>(&url, &req).await }),
            if removing { "Icon removed" } else { "Icon updated" },
            move |i| icon_src.set(i.icon),
        );
    };
    let add_alias = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let url = format!("/admin/inboxes/{}/aliases", id.get_value());
        let name = alias_name.get_untracked();
        let req = AliasRequest { address: format!("{}@{}", alias.get_untracked().trim(), alias_domain.get_value()), display_name: (!name.trim().is_empty()).then_some(name) };
        alias.set(String::new());
        alias_name.set(String::new());
        run(Box::pin(async move { api::post::<_, AdminInbox>(&url, &req).await }), "Address added", |_| {});
    };
    let rename_alias = move |address: String, name: String| {
        let url = format!("/admin/inboxes/{}/aliases/{}/name", id.get_value(), api::enc(&address));
        let req = AliasRequest { address, display_name: (!name.trim().is_empty()).then_some(name) };
        run(Box::pin(async move { api::put::<_, AdminInbox>(&url, &req).await }), "Display name saved", |_| {});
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
        let url = format!("/admin/inboxes/{}/members", id.get_value());
        let apply = {
            let email = email.clone();
            move || {
                let (url, req) = (url.clone(), RoleChange { email: email.clone(), role });
                run(
                    Box::pin(async move { api::put::<_, AdminInbox>(&url, &req).await }),
                    if role.is_some() { "Role updated" } else { "Member removed" },
                    |_| {},
                );
            }
        };
        if role.is_none() {
            ctx.ask("Remove from mailbox?", format!("{email} loses access to this mailbox immediately."), "Remove", apply);
        } else {
            apply();
        }
    };
    let save_signature = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let url = format!("/admin/inboxes/{}/signature", id.get_value());
        let req = MailboxSignatureUpdate { body: signature_body.get_untracked() };
        run(Box::pin(async move { api::put::<_, AdminInbox>(&url, &req).await }), "Mailbox signature saved", |_| {});
    };
    let address = inbox.address.clone();
    let address_for_check = address.clone();
    let delete = move |_| {
        let keep = keep_stalwart.get_untracked();
        let url = format!("/admin/inboxes/{}{}", id.get_value(), if keep { "?keep_stalwart=true" } else { "" });
        let navigate = navigate.clone();
        run(
            Box::pin(async move { api::delete::<ActionResult>(&url).await }),
            if keep { "Mailbox removed from PoPosta; its mail stays in Stalwart" } else { "Mailbox deleted" },
            move |_| navigate("/admin/mailboxes", Default::default()),
        );
    };
    let d = data();
    let users = move || d.overview.with(|o| o.as_ref().map(|o| o.users.clone()).unwrap_or_default());
    // Add box: people or a bot. Stays on "Add bot" while this mailbox's new key is shown.
    let inbox_id = inbox.id.clone();
    let adding_bot = RwSignal::new(d.bot_key.with_untracked(|k| k.as_ref().is_some_and(|k| k.bot.inbox_id == inbox_id)));
    let bot_name = RwSignal::new(String::new());
    let bot_role = RwSignal::new(Role::Drafter);
    let bot_never = RwSignal::new(false);
    let bot_until = RwSignal::new(default_expiry());
    let add_bot = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let expires_at = match expiry_value(bot_never, bot_until) {
            Ok(v) => v,
            Err(m) => return ctx.toast(m, None),
        };
        let url = format!("/admin/inboxes/{}/bots", id.get_value());
        let req = BotCreate { name: bot_name.get_untracked(), role: bot_role.get_untracked(), expires_at };
        run(Box::pin(async move { api::post::<_, BotKeyIssued>(&url, &req).await }), "Bot added", move |k| d.bot_key.set(Some(k)));
    };
    let delete_bot = move |bot_id: String, name: String| {
        let url = format!("/bots/{}", api::enc(&bot_id));
        ctx.ask(
            format!("Delete {name}?"),
            "A bot belongs to this mailbox only, so removing it deletes it: its key stops working at once and its own drafts are removed.",
            "Delete bot",
            move || {
                let url = url.clone();
                act_then(Box::pin(async move { api::delete::<ActionResult>(&url).await }), |_| {});
            },
        );
    };
    let this_inbox = inbox.id.clone();
    let new_key = move || d.bot_key.get().filter(|k| k.bot.inbox_id == this_inbox);
    // Add-people picker: people who use PoPosta but have no access here,
    // filtered by what is being typed after the last comma.
    let member_emails = StoredValue::new(inbox.members.iter().map(|m| m.email.to_lowercase()).collect::<Vec<_>>());
    let picker_open = RwSignal::new(false);
    let highlight = RwSignal::new(0usize);
    let seps: &[char] = &[',', ';', ' ', '\n'];
    let current_token = move || invite_emails.with(|t| t.rsplit(seps).next().unwrap_or("").trim().to_lowercase());
    let candidates = move || {
        let token = current_token();
        let typed: Vec<String> = invite_emails.with(|t| t.split(seps).map(|x| x.trim().to_lowercase()).collect());
        users()
            .into_iter()
            .filter(|u| {
                let e = u.email.to_lowercase();
                !member_emails.with_value(|m| m.contains(&e)) && !typed.contains(&e)
            })
            .filter(|u| token.is_empty() || u.email.to_lowercase().contains(&token) || u.name.to_lowercase().contains(&token))
            .collect::<Vec<_>>()
    };
    let pick = move |email: String| {
        let typed = invite_emails.get_untracked();
        let cut = typed.rfind(seps).map(|i| i + 1).unwrap_or(0);
        let mut next = typed[..cut].trim_end().to_string();
        if !next.is_empty() {
            next.push(' ');
        }
        next.push_str(&email);
        next.push_str(", ");
        invite_emails.set(next);
        highlight.set(0);
    };
    let picker_keys = move |ev: leptos::ev::KeyboardEvent| {
        let list = candidates();
        match ev.key().as_str() {
            "ArrowDown" => {
                ev.prevent_default();
                picker_open.set(true);
                highlight.update(|h| *h = (*h + 1).min(list.len().saturating_sub(1)));
            }
            "ArrowUp" => {
                ev.prevent_default();
                highlight.update(|h| *h = h.saturating_sub(1));
            }
            "Enter" if picker_open.get_untracked() && !current_token().is_empty() && !list.is_empty() => {
                ev.prevent_default();
                if let Some(u) = list.get(highlight.get_untracked().min(list.len() - 1)) {
                    pick(u.email.clone());
                }
            }
            "Escape" => picker_open.set(false),
            _ => {}
        }
    };
    let mark = poposta_core::display::initials(&inbox.display_name);
    let sig_preview = {
        let inbox_id = inbox.id.clone();
        move || match (ctx.me.get(), ctx.inbox(&inbox_id)) {
            (Some(me), Some(i)) => crate::dialogs::preview(&signature_body.get(), &i, &me),
            _ => signature_body.get(),
        }
    };

    view! {
        <div class="admin-body">
            <A href="/admin/mailboxes" attr:class="back-crumb"><i inner_html=icon("back")></i>"All mailboxes"</A>
            <div class="page-head manage-head">
                <label class="mark-edit" class:editable=move || is_admin.get() data-tip=move || if is_admin.get() { "Change icon (any image, cropped to a square)" } else { "" }>
                    {move || view! { <MailboxMark mark=mark.clone() icon=icon_src.get() big=true/> }}
                    <Show when=move || is_admin.get()>
                        <span class="mark-pen">{move || if icon_busy.get() { "…" } else { "✎" }}</span>
                        <input type="file" accept="image/*" hidden=true on:change=move |ev| {
                            icon_busy.set(true);
                            spawn_local(async move {
                                match crate::ui::crop_icon_from_input(&ev).await {
                                    Ok(Some(data)) => set_icon(Some(data)),
                                    Ok(None) => {}
                                    Err(e) => ctx.toast(e, None),
                                }
                                icon_busy.set(false);
                            });
                        }/>
                    </Show>
                </label>
                <div class="title-edit">
                    {move || if editing_name.get() {
                        view! {
                            <input class="title-input" autofocus=true prop:value=move || display.get()
                                on:input=move |ev| display.set(event_target_value(&ev))
                                on:blur=move |_| finish_rename()
                                on:keydown=move |ev| match ev.key().as_str() {
                                    "Enter" => finish_rename(),
                                    "Escape" => { display.set(original_name.get_value()); editing_name.set(false); }
                                    _ => {}
                                }/>
                        }.into_any()
                    } else {
                        view! {
                            <h1 class="editable-title" data-tip="Click to rename" on:click=move |_| editing_name.set(true)>
                                {move || display.get()}<i inner_html=icon("pen")></i>
                            </h1>
                        }.into_any()
                    }}
                    <small>{inbox.address.clone()}</small>
                </div>
                <div class="head-actions">
                    <Show when=move || is_admin.get() && icon_src.with(|i| i.is_some())>
                        <button class="icon-text" on:click=move |_| set_icon(None)>"Remove icon"</button>
                    </Show>
                    <A href=format!("/i/{}/inbox", inbox.slug) attr:class="icon-text">"Open mailbox"</A>
                </div>
            </div>

            <section class="card">
                <h2>"Addresses"</h2>
                <p class="hint">"Each address can send with its own display name. The main address uses the mailbox name (click it at the top to change)."</p>
                <table class="members addresses">
                    <thead><tr><th>"Address"</th><th>"Display name when sending"</th><th></th></tr></thead>
                    <tbody>
                        <tr>
                            <td><b>{inbox.address.clone()}</b>" "<span class="chip primary-chip">"Main"</span></td>
                            <td class="muted">{move || display.get()}</td>
                            <td></td>
                        </tr>
                        {inbox.aliases.iter().map(|a| {
                            let addr = a.address.clone();
                            let addr2 = a.address.clone();
                            view! {
                                <tr>
                                    <td>{a.address.clone()}</td>
                                    <td><input class="inline-input" placeholder=move || format!("{} (mailbox name)", display.get()) value=a.display_name.clone().unwrap_or_default()
                                        on:change=move |ev| rename_alias(addr.clone(), event_target_value(&ev))/></td>
                                    <td>
                                        <Show when=move || is_admin.get()>
                                            <button class="icon" data-tip="Remove this address" aria-label="Remove address" on:click={
                                                let addr = addr2.clone();
                                                move |_| {
                                                    let url = format!("/admin/inboxes/{}/aliases/{}", id.get_value(), api::enc(&addr));
                                                    ctx.ask("Remove address?", format!("Mail sent to {addr} will no longer arrive in this mailbox."), "Remove address", move || {
                                                        let url = url.clone();
                                                        run(Box::pin(async move { api::delete::<AdminInbox>(&url).await }), "Address removed", |_| {});
                                                    });
                                                }
                                            }><i inner_html=icon("trash")></i></button>
                                        </Show>
                                    </td>
                                </tr>
                            }
                        }).collect_view()}
                    </tbody>
                </table>
                <Show when=move || is_admin.get()>
                    <form class="inline-form" on:submit=add_alias>
                        // Same domain only: type the part before @.
                        <span class="local-part">
                            <input type="text" required=true placeholder="name" autocomplete="off" aria-label="New address (part before @)"
                                prop:value=move || alias.get()
                                on:input=move |ev| alias.set(event_target_value(&ev).split('@').next().unwrap_or("").trim().to_string())/>
                            <span class="domain-suffix">{format!("@{}", alias_domain.get_value())}</span>
                        </span>
                        <input placeholder="Display name (optional)" prop:value=move || alias_name.get() on:input=move |ev| alias_name.set(event_target_value(&ev))/>
                        <button class="icon-text" type="submit"><i inner_html=icon("plus")></i>"Add address"</button>
                    </form>
                </Show>
                <div class="switch-row">
                    <label class="switch">
                        <input type="checkbox" prop:checked=move || autolabel_on.get() on:change=move |ev| {
                            autolabel_on.set(event_target_checked(&ev));
                            save_settings(if autolabel_on.get_untracked() { "Auto-create labels on" } else { "Auto-create labels off" });
                        }/>
                        <span class="slider"></span>
                    </label>
                    <div>
                        <b>"Auto-create labels"</b>
                        <small>{format!("Mail sent to {slug}+invoices@… gets the label “invoices”. Off: only labels that already exist are applied. On: missing labels are created too (up to 200), so anyone on the internet can add labels by inventing plus addresses.")}</small>
                    </div>
                </div>
            </section>

            <section class="card">
                <h2>"Members"</h2>
                <div class="table-wrap">
                <table class="members">
                    <thead><tr><th>"Member"</th><th>"Role"</th><th>"Last active"</th><th></th></tr></thead>
                    <tbody>
                        {inbox.members.iter().map(|m| {
                            let email = m.email.clone();
                            let email2 = m.email.clone();
                            let role = m.role;
                            let choices: &'static [Role] = if m.bot { &Role::BOT } else { &Role::ALL };
                            let last = match m.last_active {
                                Some(t) => util::day_label(t),
                                None if m.pending => "—".into(),
                                None => "Never".into(),
                            };
                            let bot = m.bot.then(|| m.person.as_ref().map(|p| (p.id.clone(), p.name.clone()))).flatten();
                            let remove = {
                                let bot = bot.clone();
                                move |_| match bot.clone() {
                                    Some((bid, name)) => delete_bot(bid, name),
                                    None => set_role(email2.clone(), None),
                                }
                            };
                            view! {
                                <tr class:bot-row=m.bot>
                                    <td>
                                        {match (&m.person, &bot) {
                                            (_, Some((bid, bname))) => {
                                                let (href, bot_name) = (format!("/admin/bots/{bid}"), bname.clone());
                                                view! {
                                                    <A href=href attr:class="person" attr:data-tip="Rename, change its key">
                                                        <span class="avatar bot-avatar" inner_html=icon("bot")></span>
                                                        <span><b>{bot_name}" "<span class="chip small-chip">"Bot"</span></b><small>"API key · click to manage"</small></span>
                                                    </A>
                                                }.into_any()
                                            }
                                            (Some(p), None) => view! { <span class="person"><crate::ui::Avatar person=p.clone()/><span><b>{p.name.clone()}</b><small>{p.email.clone()}</small></span></span> }.into_any(),
                                            (None, None) => view! { <span class="person"><span class="avatar">"?"</span><span><b>{m.email.clone()}</b><small>"Invited — joins on first sign-in"</small></span></span> }.into_any(),
                                        }}
                                    </td>
                                    <td>
                                        <select on:change=move |ev| set_role(email.clone(), Role::parse(&event_target_value(&ev)))>
                                            {choices.iter().copied().map(|r| view! {
                                                <option value=r.as_str() selected=r == role>{r.label()}</option>
                                            }).collect_view()}
                                        </select>
                                    </td>
                                    <td class="muted nowrap">{last}</td>
                                    <td><button class="icon" data-tip=if m.bot { "Delete bot" } else { "Remove from mailbox" } aria-label="Remove" on:click=remove><i inner_html=icon("trash")></i></button></td>
                                </tr>
                            }
                        }).collect_view()}
                    </tbody>
                </table>
                </div>
                {move || new_key().map(|k| view! { <KeyReveal issued=k on_done=Callback::new(move |_| d.bot_key.set(None))/> })}
                <div class="add-people-box">
                <div class="add-tabs" role="tablist">
                    <button type="button" role="tab" class:active=move || !adding_bot.get() aria-selected=move || (!adding_bot.get()).to_string()
                        on:click=move |_| adding_bot.set(false)><i inner_html=icon("users")></i>"Add people"</button>
                    <button type="button" role="tab" class:active=move || adding_bot.get() aria-selected=move || adding_bot.get().to_string()
                        on:click=move |_| adding_bot.set(true)><i inner_html=icon("bot")></i>"Add bot"</button>
                </div>
                <Show when=move || adding_bot.get()>
                    <form class="add-people add-bot" on:submit=add_bot>
                        <input required=true maxlength="80" placeholder="Bot name, e.g. Support triage" aria-label="Bot name"
                            prop:value=move || bot_name.get() on:input=move |ev| bot_name.set(event_target_value(&ev))/>
                        <select aria-label="Bot role" on:change=move |ev| bot_role.set(Role::parse(&event_target_value(&ev)).unwrap_or(Role::Drafter))>
                            {Role::BOT.into_iter().map(|r| view! { <option value=r.as_str() selected=r == Role::Drafter>{r.label()}</option> }).collect_view()}
                        </select>
                        <ExpiryInput never=bot_never until=bot_until/>
                        <button class="primary" type="submit">"Add bot"</button>
                    </form>
                    <small class="hint">"The bot belongs to this mailbox only and reaches it through the API or MCP with its key. The key and a prompt for your AI assistant are shown once, right after you add it; later you can only replace the key (with a new expiry) on the bot's page."</small>
                </Show>
                <Show when=move || !adding_bot.get()>
                <form class="add-people" on:submit=invite>
                    <div class="people-picker">
                        <input placeholder="Pick a person or type an email address" aria-label="People to add" autocomplete="off"
                            role="combobox" aria-expanded=move || picker_open.get().to_string()
                            prop:value=move || invite_emails.get()
                            on:focus=move |_| picker_open.set(true)
                            on:blur=move |_| picker_open.set(false)
                            on:keydown=picker_keys
                            on:input=move |ev| { invite_emails.set(event_target_value(&ev)); picker_open.set(true); highlight.set(0); }/>
                        <Show when=move || picker_open.get() && !candidates().is_empty()>
                            <ul class="picker-list" role="listbox">
                                <li class="picker-head">"People without access to this mailbox"</li>
                                {move || candidates().into_iter().enumerate().map(|(n, u)| {
                                    let email = u.email.clone();
                                    view! {
                                        <li role="option" class:active=move || highlight.get() == n
                                            on:mouseenter=move |_| highlight.set(n)
                                            on:mousedown=move |ev| { ev.prevent_default(); pick(email.clone()); }>
                                            <crate::ui::Avatar person=u.clone() class="mini"/>
                                            <b>{u.name.clone()}</b>
                                            <small>{u.email.clone()}</small>
                                        </li>
                                    }
                                }).collect_view()}
                            </ul>
                        </Show>
                    </div>
                    <select on:change=move |ev| invite_role.set(Role::parse(&event_target_value(&ev)).unwrap_or(Role::User))>
                        {Role::ALL.into_iter().map(|r| view! { <option value=r.as_str() selected=r == Role::User>{r.label()}</option> }).collect_view()}
                    </select>
                    <button class="primary" type="submit">"Add"</button>
                </form>
                <small class="hint">"Pick people from the list or type any email address; separate several with commas. Anyone who hasn’t signed in yet gets access on their first sign-in."</small>
                </Show>
                </div>
                <div class="help-block"><RolesHelp/></div>
            </section>

            <form class="card sig-form" on:submit=save_signature>
                <h2>"Signature"</h2>
                <p class="hint">"One signature per mailbox. New messages start with it; each person can switch to their own custom signature in the top-right menu."</p>
                <textarea prop:value=move || signature_body.get() on:input=move |ev| signature_body.set(event_target_value(&ev)) placeholder="Best regards,\n{{name}}\n{{inbox}}"></textarea>
                <crate::dialogs::PlaceholderHelp/>
                <div class="sig-preview-box">
                    <small>"Preview (as it would look for you)"</small>
                    <pre>{sig_preview}</pre>
                </div>
                <div class="dialog-actions"><button class="primary" type="submit">"Save signature"</button></div>
            </form>

            <Show when=move || is_admin.get()>
                <section class="card danger-zone">
                    <h2>"Delete mailbox"</h2>
                    <p class="warning">{move || if keep_stalwart.get() {
                        "PoPosta forgets this mailbox: its members, labels, drafts, bots and read state. The Stalwart mailbox and its mail stay on the mail server and keep receiving mail; add the same address again later to bring it back."
                    } else {
                        "This also deletes the Stalwart mailbox in the background, with all its mail, and removes every membership, label, draft and bot. This cannot be undone."
                    }}</p>
                    <label class="check-inline small">
                        <input type="checkbox" prop:checked=move || keep_stalwart.get() on:change=move |ev| keep_stalwart.set(event_target_checked(&ev))/>
                        "Keep the Stalwart mailbox and its mail, only remove it from PoPosta"
                    </label>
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

/// Every mailbox with a role select ("No access" included). `current` holds
/// (slug or id, role) pairs; changes go to `on_change` as (inbox id, role).
#[component]
fn MailboxRoles(
    #[prop(into)] current: Signal<Vec<(String, Role)>>,
    on_change: Callback<(String, Option<Role>)>,
) -> impl IntoView {
    let choices: &'static [Role] = &Role::ALL;
    let d = data();
    view! {
        <div class="table-wrap">
        <table class="members mailbox-roles">
            <thead><tr><th>"Mailbox"</th><th>"Role"</th></tr></thead>
            <tbody>
                {move || {
                    let roles = current.get();
                    d.overview.get().map(|o| by_domain(o.inboxes).into_iter().map(|(domain, list)| view! {
                        <tr class="group-row"><th colspan="2"><i inner_html=icon("globe")></i>{domain}</th></tr>
                        {list.into_iter().map(|i| {
                        let role = roles.iter().find(|(k, _)| *k == i.slug || *k == i.id).map(|(_, r)| *r);
                        let inbox_id = i.id.clone();
                        view! {
                            <tr class:no-access=role.is_none()>
                                <td><span class="person">
                                    <MailboxMark mark=poposta_core::display::initials(&i.display_name) icon=i.icon.clone()/>
                                    <span><b>{i.display_name.clone()}</b><small>{i.address.clone()}</small></span>
                                </span></td>
                                <td>
                                    <select aria-label=format!("Role in {}", i.display_name)
                                        on:change=move |ev| on_change.run((inbox_id.clone(), Role::parse(&event_target_value(&ev))))>
                                        <option value="" selected=role.is_none()>"No access"</option>
                                        {choices.iter().copied().map(|r| view! {
                                            <option value=r.as_str() selected=role == Some(r)>{r.label()}</option>
                                        }).collect_view()}
                                    </select>
                                </td>
                            </tr>
                        }
                        }).collect_view()}
                    }).collect_view())
                }}
            </tbody>
        </table>
        </div>
    }
}

/// The domain part of an address.
fn domain_of(address: &str) -> String {
    address.rsplit_once('@').map(|(_, d)| d.to_lowercase()).unwrap_or_default()
}

/// Mailboxes grouped by the domain of their main address, domains and
/// mailboxes sorted by address.
fn by_domain(mut inboxes: Vec<AdminInbox>) -> Vec<(String, Vec<AdminInbox>)> {
    inboxes.sort_by_key(|i| (domain_of(&i.address), i.address.to_lowercase()));
    let mut out: Vec<(String, Vec<AdminInbox>)> = Vec::new();
    for i in inboxes {
        let d = domain_of(&i.address);
        match out.last_mut() {
            Some((last, list)) if *last == d => list.push(i),
            _ => out.push((d, vec![i])),
        }
    }
    out
}

fn mailbox_chips(list: &[UserMembership]) -> AnyView {
    if list.is_empty() {
        view! { <span class="muted">"No mailboxes yet"</span> }.into_any()
    } else {
        view! { <div class="chips">{list.iter().map(|m| view! {
            <span class="chip">{format!("{} · {}", m.inbox_name, m.role.label())}</span>
        }).collect_view()}</div> }.into_any()
    }
}

fn invite_expired(u: &AdminUser) -> bool {
    u.invite_expires.is_some_and(|t| t < util::now_ms())
}

/// Runs an admin call, toasts the result, then `after(ok)`.
fn act_then(fut: Fut<ActionResult>, after: impl FnOnce(bool) + 'static) {
    let ctx = ctx();
    let d = data();
    spawn_local(async move {
        match fut.await {
            Ok(r) => {
                ctx.toast(r.message, None);
                d.reload();
                after(true);
            }
            Err(e) => {
                ctx.error(&e);
                after(false);
            }
        }
    });
}

#[component]
pub fn Users() -> impl IntoView {
    let ctx = ctx();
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
    let bump = move |_| version.update(|v| *v += 1);

    // Invite: one email, a role per mailbox.
    let show_invite = RwSignal::new(false);
    let email = RwSignal::new(String::new());
    let picks = RwSignal::new(Vec::<(String, Role)>::new());
    let pick = Callback::new(move |(inbox_id, role): (String, Option<Role>)| {
        picks.update(|p| {
            p.retain(|(id, _)| *id != inbox_id);
            if let Some(r) = role {
                p.push((inbox_id, r));
            }
        });
    });
    let invite = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let req = AdminInviteRequest {
            email: email.get_untracked(),
            mailboxes: picks.get_untracked().into_iter().map(|(inbox_id, role)| InviteMailbox { inbox_id, role }).collect(),
        };
        act_then(Box::pin(async move { api::post::<_, ActionResult>("/admin/invites", &req).await }), move |ok| {
            if ok {
                email.set(String::new());
                picks.set(vec![]);
                show_invite.set(false);
            }
            version.update(|v| *v += 1);
        });
    };
    let summary = move || {
        rows.with(|r| {
            r.as_ref()
                .map(|r| {
                    let pending = r.iter().filter(|u| u.pending).count();
                    let people = r.len() - pending;
                    match pending {
                        0 => format!("{people} people"),
                        n => format!("{people} people · {n} pending invitation{}", if n == 1 { "" } else { "s" }),
                    }
                })
                .unwrap_or_default()
        })
    };

    view! {
        <div class="admin-body">
            <div class="page-head">
                <h1>"Users"</h1>
                <span class="muted">{summary}</span>
                <button class="primary" on:click=move |_| show_invite.update(|s| *s = !*s)>
                    <i inner_html=icon("plus")></i>"Invite person"
                </button>
            </div>

            <Show when=move || show_invite.get()>
                <form class="card form-grid" on:submit=invite>
                    <h2>"Invite a person"</h2>
                    <p class="hint">"Sign-in goes through your identity provider, so PoPosta never creates passwords or sends invitation mail. When this person first signs in with the verified email below, they get these mailboxes. Someone who already signed in gets access immediately."</p>
                    <label>"Email"<input type="email" required=true autofocus=true placeholder="name@company.com" prop:value=move || email.get() on:input=move |ev| email.set(event_target_value(&ev))/></label>
                    <div>
                        <b class="field-title">"Mailboxes and roles"</b>
                        <MailboxRoles current=Signal::derive(move || picks.get()) on_change=pick/>
                    </div>
                    <div class="dialog-actions">
                        <button class="primary" type="submit" prop:disabled=move || picks.with(|p| p.is_empty())>
                            {move || match picks.with(|p| p.len()) {
                                0 => "Pick at least one mailbox".to_string(),
                                1 => "Invite to 1 mailbox".to_string(),
                                n => format!("Invite to {n} mailboxes"),
                            }}
                        </button>
                        <button class="icon-text" type="button" on:click=move |_| show_invite.set(false)>"Cancel"</button>
                    </div>
                </form>
            </Show>

            <section class="card">
                <p class="hint">"Everyone who has signed in, including people without mailboxes, and invitations that are still waiting for a first sign-in. Click a row to change mailboxes and roles."</p>
                <div class="table-wrap">
                <table class="members users clickable">
                    <thead><tr><th>"Person"</th><th>"Mailboxes"</th><th>"Last sign-in"</th><th></th></tr></thead>
                    <tbody>
                        {move || rows.get().map(|list| list.into_iter().map(|u| {
                            let navigate = use_navigate();
                            let href = if u.pending {
                                format!("/admin/invites/{}", api::enc(&u.person.email))
                            } else {
                                format!("/admin/users/{}", u.person.id)
                            };
                            let is_me = !u.pending && u.person.id == me;
                            let expired = invite_expired(&u);
                            let invited = u.person.email.clone();
                            view! {
                                <tr class:pending-row=u.pending on:click=move |_| navigate(&href, Default::default())>
                                    <td><span class="person">
                                        <span class=format!("avatar av-{}", u.person.color)>{if u.pending { "?".to_string() } else { u.person.initials.clone() }}</span>
                                        <span>
                                            <b>{u.person.name.clone()}{is_me.then(|| " (you)")}
                                                {u.is_admin.then(|| view! { " " <span class="chip primary-chip small-chip">"PoPosta admin"</span> })}
                                                {u.pending.then(|| view! { " " <span class=if expired { "chip danger-chip small-chip" } else { "chip warn-chip small-chip" }>
                                                    {if expired { "Invitation expired" } else { "Invitation pending" }}</span> })}
                                            </b>
                                            <small>{if u.pending { "Gets access on first sign-in".to_string() } else { u.person.email.clone() }}</small>
                                        </span>
                                    </span></td>
                                    <td>{mailbox_chips(&u.memberships)}</td>
                                    <td class="muted nowrap" title=if u.pending {
                                        u.invite_expires.map(|t| format!("Invitation {} {}", if expired { "expired" } else { "expires" }, util::full_time(t))).unwrap_or_default()
                                    } else {
                                        u.last_login.map(util::full_time).unwrap_or_default()
                                    }>{if u.pending {
                                        u.invite_expires.map(|t| format!("{} {}", if expired { "Expired" } else { "Expires" }, util::list_time(t))).unwrap_or_default()
                                    } else {
                                        u.last_login.map(util::list_time).unwrap_or_else(|| "—".into())
                                    }}</td>
                                    <td class="row-end">
                                        {u.pending.then(|| {
                                            let invited = invited.clone();
                                            view! {
                                                <button class="icon" data-tip="Delete invitation" aria-label="Delete invitation" on:click=move |ev| {
                                                    ev.stop_propagation();
                                                    let url = format!("/admin/invites/{}", api::enc(&invited));
                                                    ctx.ask("Delete invitation?", format!("{invited} will not get any mailboxes when they sign in."), "Delete invitation", move || {
                                                        let url = url.clone();
                                                        act_then(Box::pin(async move { api::delete::<ActionResult>(&url).await }), bump);
                                                    });
                                                }><i inner_html=icon("trash")></i></button>
                                            }
                                        })}
                                    </td>
                                </tr>
                            }
                        }).collect_view())}
                    </tbody>
                </table>
                </div>
            </section>

            <section class="card"><RolesHelp open=true/></section>
        </div>
    }
}

/// One person: mailboxes and roles, PoPosta admin rights, sessions, delete.
#[component]
pub fn UserDetail() -> impl IntoView {
    let ctx = ctx();
    let params = use_params_map();
    let user_id = Memo::new(move |_| params.read().get("id").unwrap_or_default());
    let detail = RwSignal::new(None::<AdminUserDetail>);
    let missing = RwSignal::new(false);
    let version = RwSignal::new(0u64);
    Effect::new(move |_| {
        let id = user_id.get();
        let _ = version.get();
        spawn_local(async move {
            match api::get::<AdminUserDetail>(&format!("/admin/users/{}", api::enc(&id))).await {
                Ok(u) => {
                    detail.set(Some(u));
                    missing.set(false);
                }
                Err(e) if e.status == 404 => missing.set(true),
                Err(e) => ctx.error(&e),
            }
        });
    });
    let refresh = move |_| version.update(|v| *v += 1);
    let set_role = Callback::new(move |(inbox_id, role): (String, Option<Role>)| {
        let url = format!("/admin/users/{}/memberships", user_id.get_untracked());
        let req = UserMembershipUpdate { inbox_id, role };
        act_then(Box::pin(async move { api::put::<_, ActionResult>(&url, &req).await }), refresh);
    });
    let roles = Signal::derive(move || {
        detail.with(|d| d.as_ref().map(|d| d.user.memberships.iter().map(|m| (m.inbox_slug.clone(), m.role)).collect()).unwrap_or_default())
    });
    let is_me = move || user_id.get() == ctx.me_id();
    let navigate = use_navigate();
    let delete_user = move |name: String| {
        let url = format!("/admin/users/{}", user_id.get_untracked());
        let navigate = navigate.clone();
        ctx.ask(
            format!("Delete {name}?"),
            "Their mailbox access, sessions, custom signatures and read state are removed. This cannot be undone.",
            "Delete user",
            move || {
                let url = url.clone();
                let navigate = navigate.clone();
                act_then(Box::pin(async move { api::delete::<ActionResult>(&url).await }), move |ok| {
                    if ok {
                        navigate("/admin/users", Default::default());
                    }
                });
            },
        );
    };

    view! {
        <div class="admin-body">
            <A href="/admin/users" attr:class="back-crumb"><i inner_html=icon("back")></i>"All users"</A>
            <Show when=move || missing.get()>
                <div class="card empty">"This person no longer exists."</div>
            </Show>
            {move || detail.get().map(|dt| {
                let u = dt.user;
                let name = u.person.name.clone();
                let delete_user = delete_user.clone();
                view! {
                    <div class="page-head">
                        <crate::ui::Avatar person=u.person.clone() class="big-avatar"/>
                        <div><h1>{u.person.name.clone()}</h1><small>{u.person.email.clone()}</small></div>
                        <span class="muted">{u.last_login.map(|t| format!("Last sign-in {}", util::full_time(t))).unwrap_or_else(|| "Never signed in".into())}</span>
                    </div>
                    <section class="card">
                        <h2>"Mailboxes and roles"</h2>
                        <MailboxRoles current=roles on_change=set_role/>
                    </section>
                    <section class="card">
                        <h2>"Access"</h2>
                        <div class="switch-row first">
                            <label class="switch">
                                <input type="checkbox" prop:checked=u.is_admin prop:disabled=is_me on:change=move |ev| {
                                    let on = event_target_checked(&ev);
                                    let url = format!("/admin/users/{}", user_id.get_untracked());
                                    act_then(Box::pin(async move { api::put::<_, ActionResult>(&url, &AdminUserUpdate { is_admin: on }).await }), refresh);
                                }/>
                                <span class="slider"></span>
                            </label>
                            <div><b>"PoPosta admin"</b><small>"Can manage every mailbox, domain and user. You can't remove your own PoPosta admin rights."</small></div>
                        </div>
                    </section>
                    <section class="card">
                        <div class="card-head">
                            <h2>"Active sessions"</h2>
                            <button class="icon-text" prop:disabled=dt.sessions.is_empty() on:click=move |_| {
                                let url = format!("/admin/users/{}/signout", user_id.get_untracked());
                                ctx.ask("Sign out everywhere?", "Every browser and device this person is signed in on is signed out at once.", "Sign out everywhere", move || {
                                    let url = url.clone();
                                    act_then(Box::pin(async move { api::post::<_, ActionResult>(&url, &()).await }), refresh);
                                });
                            }><i inner_html=icon("logout")></i>"Sign out everywhere"</button>
                        </div>
                        {if dt.sessions.is_empty() {
                            view! { <p class="muted">"Not signed in anywhere right now."</p> }.into_any()
                        } else {
                            view! {
                                <div class="table-wrap">
                                <table class="members sessions">
                                    <thead><tr><th>"Browser"</th><th>"IP address"</th><th>"Signed in"</th><th>"Last used"</th><th></th></tr></thead>
                                    <tbody>
                                        {dt.sessions.into_iter().map(|sn| {
                                            let url = format!("/admin/users/{}/sessions/{}", user_id.get_untracked(), api::enc(&sn.id));
                                            let current = sn.current;
                                            view! {
                                                <tr>
                                                    <td><span class="session-browser" title=sn.user_agent.clone().unwrap_or_default()>
                                                        <i inner_html=icon("monitor")></i>
                                                        <b>{sn.browser.clone()}</b>
                                                        {current.then(|| view! { <span class="chip primary-chip small-chip">"This browser"</span> })}
                                                    </span></td>
                                                    <td class="mono">{sn.ip.clone().unwrap_or_else(|| "—".into())}</td>
                                                    <td class="muted nowrap" title=util::full_time(sn.created_at)>{util::list_time(sn.created_at)}</td>
                                                    <td class="muted nowrap" title=util::full_time(sn.last_seen)>{util::list_time(sn.last_seen)}</td>
                                                    <td class="row-end">
                                                        <button class="icon-text" on:click=move |_| {
                                                            let msg = if current { "This is your current browser: you will need to sign in again." } else { "That browser or device is signed out at once." };
                                                            let url = url.clone();
                                                            ctx.ask("Sign out this session?", msg, "Sign out", move || {
                                                                let url = url.clone();
                                                                act_then(Box::pin(async move { api::delete::<ActionResult>(&url).await }), move |ok| {
                                                                    if ok && current {
                                                                        util::set_location("/login");
                                                                    } else {
                                                                        version.update(|v| *v += 1);
                                                                    }
                                                                });
                                                            });
                                                        }>"Sign out"</button>
                                                    </td>
                                                </tr>
                                            }
                                        }).collect_view()}
                                    </tbody>
                                </table>
                                </div>
                            }.into_any()
                        }}
                    </section>
                    <section class="card danger-zone">
                        <h2>"Delete user"</h2>
                        <p class="hint">"Removes this person from PoPosta: mailbox access, sessions, custom signatures and read state. Mail in the shared mailboxes stays. If they sign in again they come back as a new person without mailboxes; to stop that, remove them in your identity provider."</p>
                        <Show when=move || !is_me() fallback=|| view! { <p class="muted">"You can't delete your own account. Another PoPosta admin can."</p> }>
                            <button class="icon-text danger" on:click={ let d = delete_user.clone(); let n = name.clone(); move |_| d(n.clone()) }>
                                <i inner_html=icon("trash")></i>"Delete user"
                            </button>
                        </Show>
                    </section>
                    <section class="card"><RolesHelp/></section>
                }
            })}
        </div>
    }
}

/// A pending invitation: change its mailboxes and roles, or delete it.
#[component]
pub fn InviteDetail() -> impl IntoView {
    let ctx = ctx();
    let params = use_params_map();
    let email = Memo::new(move |_| params.read().get("email").unwrap_or_default().to_lowercase());
    let invite = RwSignal::new(None::<AdminUser>);
    let loaded = RwSignal::new(false);
    let version = RwSignal::new(0u64);
    Effect::new(move |_| {
        let e = email.get();
        let _ = version.get();
        spawn_local(async move {
            match api::get::<Vec<AdminUser>>("/admin/users").await {
                Ok(list) => {
                    invite.set(list.into_iter().find(|u| u.pending && u.person.email == e));
                    loaded.set(true);
                }
                Err(e) => ctx.error(&e),
            }
        });
    });
    let navigate = use_navigate();
    let back = move || navigate("/admin/users", Default::default());
    let set_role = {
        let back = back.clone();
        Callback::new(move |(inbox_id, role): (String, Option<Role>)| {
            let last = invite.with_untracked(|i| i.as_ref().map(|i| i.memberships.len() <= 1).unwrap_or(false));
            let url = format!("/admin/invites/{}/memberships", api::enc(&email.get_untracked()));
            let req = UserMembershipUpdate { inbox_id, role };
            let back = back.clone();
            let apply = move || {
                let (url, req, back) = (url.clone(), req.clone(), back.clone());
                act_then(Box::pin(async move { api::put::<_, ActionResult>(&url, &req).await }), move |_| {
                    if role.is_none() && last {
                        back();
                    } else {
                        version.update(|v| *v += 1);
                    }
                });
            };
            if role.is_none() && last {
                version.update(|v| *v += 1); // put the select back unless confirmed
                ctx.ask("Delete the invitation?", "This is the only mailbox in the invitation, so the whole invitation is deleted.", "Delete invitation", apply);
            } else {
                apply();
            }
        })
    };
    let roles = Signal::derive(move || {
        invite.with(|i| i.as_ref().map(|i| i.memberships.iter().map(|m| (m.inbox_slug.clone(), m.role)).collect()).unwrap_or_default())
    });
    let remove = move |_| {
        let e = email.get_untracked();
        let url = format!("/admin/invites/{}", api::enc(&e));
        let back = back.clone();
        ctx.ask("Delete invitation?", format!("{e} will not get any mailboxes when they sign in."), "Delete invitation", move || {
            let (url, back) = (url.clone(), back.clone());
            act_then(Box::pin(async move { api::delete::<ActionResult>(&url).await }), move |ok| {
                if ok {
                    back();
                }
            });
        });
    };

    view! {
        <div class="admin-body">
            <A href="/admin/users" attr:class="back-crumb"><i inner_html=icon("back")></i>"All users"</A>
            <Show when=move || loaded.get() && invite.with(|i| i.is_none())>
                <div class="card empty">"There is no pending invitation for this address. They may have signed in already."</div>
            </Show>
            {move || invite.get().map(|u| {
                let expired = invite_expired(&u);
                let remove = remove.clone();
                view! {
                    <div class="page-head">
                        <span class=format!("avatar big-avatar av-{}", u.person.color)>"?"</span>
                        <div><h1>{u.person.email.clone()}</h1><small>"Gets these mailboxes on first sign-in with this verified email"</small></div>
                        <span class=if expired { "chip danger-chip" } else { "chip warn-chip" }>
                            {match (expired, u.invite_expires) {
                                (true, Some(t)) => format!("Invitation expired {}", util::list_time(t)),
                                (false, Some(t)) => format!("Invitation pending · expires {}", util::list_time(t)),
                                _ => "Invitation pending".to_string(),
                            }}
                        </span>
                    </div>
                    <section class="card">
                        <h2>"Mailboxes and roles"</h2>
                        <p class="hint">"Changes apply to the invitation right away; nothing is sent to the person. Changing a role also renews the invitation for 30 days."</p>
                        <MailboxRoles current=roles on_change=set_role/>
                    </section>
                    <section class="card danger-zone">
                        <h2>"Delete invitation"</h2>
                        <p class="hint">"If they sign in later anyway, they appear as a person without mailboxes."</p>
                        <button class="icon-text danger" on:click=remove><i inner_html=icon("trash")></i>"Delete invitation"</button>
                    </section>
                    <section class="card"><RolesHelp/></section>
                }
            })}
        </div>
    }
}

/// What Viewer, Drafter, User, Manager and PoPosta admin can do, and how bots
/// reach the API.
#[component]
pub fn RolesHelp(#[prop(optional)] open: bool) -> impl IntoView {
    view! {
        <details class="roles-help" open=open>
            <summary><i inner_html=icon("help")></i>"What can each role do?"</summary>
            <table class="kv roles">
                <tr><th>"Viewer"<small>"per mailbox"</small></th>
                    <td>"Reads and searches the mailbox. Has their own read/unread state. Cannot write, send or change anything shared."</td></tr>
                <tr><th>"Drafter"<small>"per mailbox"</small></th>
                    <td>"Everything a Viewer can, plus: write, edit and discard shared drafts, with attachments. Cannot send: someone with the User role reviews and sends their drafts."</td></tr>
                <tr><th>"User"<small>"per mailbox"</small></th>
                    <td>"Everything a Drafter can, plus: reply, send and forward from the mailbox's addresses, labels, archive, spam and trash, star, assign conversations, and edit the shared signatures."</td></tr>
                <tr><th>"Manager"<small>"per mailbox"</small></th>
                    <td>"Everything a User can, plus: add and remove people in this mailbox, change their roles, manage the mailbox's bots and their keys, and change the mailbox's display name and plus-address label setting."</td></tr>
                <tr><th>"Bot"<small>"API key"</small></th>
                    <td>"Belongs to exactly one mailbox and reaches it with an API key instead of signing in, as Viewer, Drafter or User. Never a Manager. A mailbox can have several bots."</td></tr>
                <tr><th>"PoPosta admin"<small>"global"</small></th>
                    <td>"Runs PoPosta: creates and deletes mailboxes, adds aliases and domains, sets mailbox icons, manages every person, bot and invitation, grants PoPosta admin, signs people out and deletes them, sees system settings and the audit log. A PoPosta admin reads a mailbox's mail only if they are also a member of it."</td></tr>
            </table>
        </details>
        <BotApiHelp/>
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
                <SignInSettings/>
                <section class="card">
                    <h2>"Server"</h2>
                    <table class="kv">
                        {row("Public URL", i.public_url.clone())}
                        {row("First PoPosta admin", i.first_admin.clone())}
                    </table>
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

/// Sign-in provider: shown, changed, and activated only after a successful
/// test sign-in by a PoPosta admin.
#[component]
fn SignInSettings() -> impl IntoView {
    let ctx = ctx();
    let info = RwSignal::new(None::<AuthSettings>);
    let editing = RwSignal::new(false);
    let issuer = RwSignal::new(String::new());
    let client_id = RwSignal::new(String::new());
    let secret = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let query = leptos_router::hooks::use_query_map();
    Effect::new(move |_| {
        spawn_local(async move {
            match api::get::<AuthSettings>("/admin/auth").await {
                Ok(i) => {
                    // Setup mode: nothing to show yet, so open the form.
                    if i.source == "setup" && i.pending.is_none() && !i.env_override {
                        editing.set(true);
                    }
                    info.set(Some(i));
                }
                Err(e) => ctx.error(&e),
            }
        });
    });
    // Back from a test sign-in.
    Effect::new(move |_| {
        let q = query.read();
        match q.get("auth").as_deref() {
            Some("activated") => ctx.toast("Test passed: the new sign-in settings are active", None),
            Some("tested") => ctx.toast("Test sign-in passed", None),
            _ => {}
        }
        if let Some(e) = q.get("auth_error") {
            error.set(Some(e));
        }
    });
    let start_edit = move |_| {
        if let Some(i) = info.get_untracked() {
            issuer.set(i.issuer);
            client_id.set(i.client_id);
        }
        secret.set(String::new());
        error.set(None);
        editing.set(true);
    };
    let save = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let s = secret.get_untracked();
        let req = AuthSettingsInput { issuer: issuer.get_untracked(), client_id: client_id.get_untracked(), client_secret: (!s.trim().is_empty()).then_some(s) };
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            match api::put::<_, AuthSettings>("/admin/auth/pending", &req).await {
                // Off to the provider: the settings go live when this sign-in works.
                Ok(_) => util::set_location("/auth/test"),
                Err(e) => {
                    busy.set(false);
                    error.set(Some(e.message));
                }
            }
        });
    };
    let discard = move |_| {
        spawn_local(async move {
            match api::delete::<AuthSettings>("/admin/auth/pending").await {
                Ok(i) => {
                    info.set(Some(i));
                    error.set(None);
                    ctx.toast("New settings discarded", None);
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    let row = |k: &'static str, v: String| view! { <tr><th>{k}</th><td>{v}</td></tr> };
    let can_edit = move || info.with(|i| i.as_ref().is_some_and(|i| !i.env_override));
    view! {
        <section class="card">
            <div class="card-head">
                <h2>"Sign-in (OIDC)"</h2>
                <Show when=move || !editing.get() && info.with(|i| i.is_some())>
                    <div class="head-actions">
                        <a class="icon-text" href="/auth/test" rel="external"
                            title="Sign in at the provider once to check that it still works with PoPosta, e.g. after changing something there">
                            <i inner_html=icon("refresh")></i>"Test sign-in"</a>
                        <Show when=can_edit>
                            <button class="icon-text" on:click=start_edit><i inner_html=icon("pen")></i>"Change"</button>
                        </Show>
                    </div>
                </Show>
            </div>
            {move || error.get().map(|e| view! { <div class="notice warn">{e}</div> })}
            {move || info.get().map(|i| {
                let redirect = i.redirect_uri.clone();
                let redirect_copy = i.redirect_uri.clone();
                let cur_issuer = i.issuer.clone();
                let cur_client = i.client_id.clone();
                let secret_text = if i.has_secret { "•••••••• (set)" } else { "not set" };
                let secret_hint = if i.has_secret { "Leave empty to keep the current secret" } else { "" };
                let last = match i.last_test.clone() {
                    Some(t) => {
                        let other = (t.issuer != i.issuer || t.client_id != i.client_id).then(|| format!("Tested with {} · {}", t.issuer, t.client_id));
                        view! {
                            <span class=if t.ok { "chip primary-chip small-chip" } else { "chip danger-chip small-chip" }>{if t.ok { "Passed" } else { "Failed" }}</span>
                            " " {util::full_time(t.at)}
                            <br/><small class="muted">{t.message.clone()}</small>
                            {other.map(|o| view! { <br/><small class="muted">{o}</small> })}
                        }.into_any()
                    }
                    None => view! { <span class="muted">"Never tested"</span> }.into_any(),
                };
                view! {
                    {i.pending.clone().map(|p| view! {
                        <div class="notice warn pending-auth">
                            <span>{format!("New settings are waiting for a test sign-in: {} · {}", p.issuer, p.client_id)}</span>
                            <a class="icon-text" href="/auth/test" rel="external">"Test sign-in"</a>
                            <button class="icon-text" on:click=discard>"Discard"</button>
                        </div>
                    })}
                    {i.env_override.then(|| view! {
                        <div class="notice">"POPOSTA_AUTH_FROM_ENV is set on the server, so these values come from poposta.env and can't be changed here."</div>
                    })}
                    <form class="auth-form" on:submit=save>
                        <table class="kv">
                            <tr><th>"Provider (issuer)"</th><td>{move || if editing.get() {
                                view! { <input type="url" required=true placeholder="https://login.example.com" prop:value=move || issuer.get() on:input=move |ev| issuer.set(event_target_value(&ev))/> }.into_any()
                            } else {
                                view! { {cur_issuer.clone()} }.into_any()
                            }}</td></tr>
                            <tr><th>"Client ID"</th><td>{move || if editing.get() {
                                view! { <input required=true prop:value=move || client_id.get() on:input=move |ev| client_id.set(event_target_value(&ev))/> }.into_any()
                            } else {
                                view! { {cur_client.clone()} }.into_any()
                            }}</td></tr>
                            <tr><th>"Client secret"</th><td>{move || if editing.get() {
                                view! { <input type="password" autocomplete="new-password" placeholder=secret_hint
                                    prop:value=move || secret.get() on:input=move |ev| secret.set(event_target_value(&ev))/> }.into_any()
                            } else {
                                view! { {secret_text} }.into_any()
                            }}</td></tr>
                            <tr><th>"Redirect URI"</th><td><code>{redirect.clone()}</code>" "
                                <button class="link" type="button" on:click=move |_| { crate::ui::copy_text(&redirect_copy); ctx.toast("Redirect URI copied", None); }>"Copy"</button></td></tr>
                            {row("Scopes", i.scopes.clone())}
                            {row("Managed in", match i.source.as_str() {
                                "database" => "This page".to_string(),
                                "setup" => "Not set up yet: enter your provider below".to_string(),
                                _ => "poposta.env on the server".to_string(),
                            })}
                            <tr><th>"Last test"</th><td>{last}</td></tr>
                        </table>
                        <Show when=move || editing.get()>
                            <p class="hint">"Saving checks that the provider answers, then sends you there to sign in with your own account. Nothing changes for anyone until that test sign-in succeeds."</p>
                            <div class="dialog-actions">
                                <button class="primary" type="submit" prop:disabled=move || busy.get()>{move || if busy.get() { "Checking the provider…" } else { "Save and test sign-in" }}</button>
                                <button class="icon-text" type="button" on:click=move |_| editing.set(false)>"Cancel"</button>
                            </div>
                        </Show>
                    </form>
                    <details class="roles-help">
                        <summary><i inner_html=icon("help")></i>"Connect Zitadel (or another OIDC provider)"</summary>
                        <ol class="steps">
                            <li>"In Zitadel, open your project and add an application of type "<b>"Web"</b>", authentication method "<b>"Code"</b>" (PKCE with a client secret)."</li>
                            <li>"Redirect URI: "<code>{redirect}</code></li>
                            <li>"Turn on "<b>"Refresh token"</b>" and "<b>"User info inside ID token"</b>", so PoPosta gets email, verified-email and name."</li>
                            <li>"Click "<b>"Change"</b>" above and enter the issuer (your Zitadel URL), client ID and client secret."</li>
                            <li>"You are sent to the provider to sign in once. The new settings go live only if that works and you sign in as a PoPosta admin, so a typo can't lock anyone out."</li>
                            <li>"After changing something at the provider, click "<b>"Test sign-in"</b>" to check it again. The result is kept under "<b>"Last test"</b>"."</li>
                        </ol>
                        <p class="hint">"People are keyed by issuer + subject; after a provider change they are re-linked by verified email on their next sign-in, and current sessions stay signed in. If sign-in ever breaks, set "<code>"POPOSTA_AUTH_FROM_ENV=true"</code>" in poposta.env and restart to fall back to the values there."</p>
                    </details>
                }
            })}
        </section>
    }
}

// ---------------------------------------------------------------------------
// Audit log
// ---------------------------------------------------------------------------

#[component]
pub fn AuditLog() -> impl IntoView {
    const PER_PAGE: i64 = 100;
    let ctx = ctx();
    let page = RwSignal::new(None::<AuditPage>);
    let offset = RwSignal::new(0i64);
    let loading = RwSignal::new(false);
    // Only the page being looked at is fetched.
    Effect::new(move |_| {
        let off = offset.get();
        loading.set(true);
        spawn_local(async move {
            match api::get::<AuditPage>(&format!("/admin/audit?limit={PER_PAGE}&offset={off}")).await {
                Ok(p) => page.set(Some(p)),
                Err(e) => ctx.error(&e),
            }
            loading.set(false);
        });
    });
    let total = move || page.with(|p| p.as_ref().map(|p| p.total).unwrap_or(0));
    let size = RwSignal::new(None::<AuditSize>);
    Effect::new(move |_| {
        spawn_local(async move {
            if let Ok(s) = api::get::<AuditSize>("/admin/audit/size").await {
                size.set(Some(s));
            }
        });
    });
    let pager = move || {
        view! {
            <div class="pager">
                <span class="muted">{move || {
                    let t = total();
                    let o = offset.get();
                    if t == 0 { "No entries".to_string() } else { format!("{}–{} of {}", o + 1, (o + PER_PAGE).min(t), t) }
                }}</span>
                <button class="icon" data-tip="Newer" aria-label="Newer entries" prop:disabled=move || offset.get() == 0 || loading.get()
                    on:click=move |_| offset.update(|o| *o = (*o - PER_PAGE).max(0))><i inner_html=icon("left")></i></button>
                <button class="icon" data-tip="Older" aria-label="Older entries" prop:disabled={move || offset.get() + PER_PAGE >= total() || loading.get()}
                    on:click=move |_| { offset.update(|o| *o += PER_PAGE); util::scroll_top(); }><i inner_html=icon("chevron")></i></button>
            </div>
        }
    };
    view! {
        <div class="admin-body wide">
            <div class="page-head"><h1>"Audit log"</h1>{pager()}</div>
            <p class="hint">"Append-only. Sign-ins and sign-outs of every person, sends, deletes, membership and signature changes, and every thread action, from every client. Newest first, 100 per page."</p>
            {move || size.get().map(|z| view! {
                <p class="hint audit-size">
                    {format!("{} entries, {} in the database{}. ",
                        z.entries, util::human_size(z.bytes),
                        z.since.map(|t| format!(", since {}", util::full_time(t))).unwrap_or_default())}
                    {format!("Lately about {:.0} a day: at that rate it grows by roughly {} a year. It is never trimmed.",
                        z.per_day, util::human_size(z.yearly_bytes))}
                </p>
            })}
            <section class="card">
                <div class="table-wrap">
                <table class="audit">
                    <thead><tr><th>"When"</th><th>"Who"</th><th>"Mailbox"</th><th>"Action"</th><th>"Detail"</th><th>"Via"</th></tr></thead>
                    <tbody class:loading=move || loading.get()>
                        {move || page.get().map(|p| p.entries.into_iter().map(|r| view! {
                            <tr>
                                <td class="nowrap">{util::full_time(r.at)}</td>
                                <td>{r.actor.clone().unwrap_or_else(|| "system".into())}</td>
                                <td>{r.inbox.clone().unwrap_or_default()}</td>
                                <td><code>{r.action.clone()}</code></td>
                                <td>{r.detail.clone().or(r.thread_id.clone().map(|t| format!("thread {t}"))).unwrap_or_default()}</td>
                                <td>{r.via.clone()}</td>
                            </tr>
                        }).collect_view())}
                    </tbody>
                </table>
                </div>
            </section>
            <Show when={move || total() > PER_PAGE}>
                <div class="pager-bottom">{pager()}</div>
            </Show>
        </div>
    }
}

// ---------------------------------------------------------------------------
// Bots: one mailbox each, API access with one key
// ---------------------------------------------------------------------------

const DAY_MS: i64 = 86_400_000;

/// "YYYY-MM-DD" -> the end of that day (UTC), in milliseconds.
fn date_to_ms(s: &str) -> Option<i64> {
    let mut it = s.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, d) = (it.next()??, it.next()??, it.next()??);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Days from 1970-01-01 (Howard Hinnant's days_from_civil).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * DAY_MS + 86_399_000)
}

/// Milliseconds -> "YYYY-MM-DD" (UTC), for a date input.
fn ms_to_date(ms: i64) -> String {
    let z = ms.div_euclid(DAY_MS) + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}

/// New keys default to 90 days.
fn default_expiry() -> String {
    ms_to_date(util::now_ms() + 90 * DAY_MS)
}

fn key_status(k: Option<&BotKeyInfo>) -> AnyView {
    match k {
        None => view! { <span class="chip warn-chip small-chip">"No key"</span> }.into_any(),
        Some(k) if k.expired => view! { <span class="chip danger-chip small-chip">"Key expired"</span> }.into_any(),
        Some(_) => view! { <span class="chip primary-chip small-chip">"Active"</span> }.into_any(),
    }
}

fn expiry_text(k: &BotKeyInfo) -> String {
    match k.expires_at {
        None => "Never expires".into(),
        Some(t) if k.expired => format!("Expired on {}", ms_to_date(t)),
        Some(t) => format!("Expires on {}", ms_to_date(t)),
    }
}

/// A freshly made key and its AI prompt, shown once.
#[component]
fn KeyReveal(issued: BotKeyIssued, on_done: Callback<()>) -> impl IntoView {
    let ctx = ctx();
    let (key, prompt) = (issued.key.clone(), issued.prompt.clone());
    let (key_copy, prompt_copy) = (key.clone(), prompt.clone());
    let expiry = issued.bot.key.as_ref().map(expiry_text).unwrap_or_default();
    view! {
        <section class="card key-reveal">
            <div class="card-head">
                <h2><i inner_html=icon("key")></i>{format!("Key for {}", issued.bot.name)}</h2>
                <button class="icon-text" on:click=move |_| on_done.run(())>"Done, hide it"</button>
            </div>
            <p class="hint">{format!("Copy it now: this is the only time it's shown. {expiry}; the key and its expiry can't be changed later, only replaced together on the bot's page.")}</p>
            <div class="key-box">
                <code>{key}</code>
                <button class="icon" data-tip="Copy key" aria-label="Copy key" on:click=move |_| { crate::ui::copy_text(&key_copy); ctx.toast("Key copied", None); }>
                    <i inner_html=icon("copy")></i></button>
            </div>
            <div class="prompt-head">
                <b>"Prompt for ChatGPT, Claude or another AI assistant"</b>
                <button class="icon" data-tip="Copy prompt" aria-label="Copy prompt" on:click=move |_| { crate::ui::copy_text(&prompt_copy); ctx.toast("Prompt copied", None); }>
                    <i inner_html=icon("copy")></i></button>
            </div>
            <p class="hint">"Paste it into a chat as is: it has the key, the MCP address and the rules for this bot's role. The assistant must be able to reach this server over the network."</p>
            <pre class="ai-prompt">{prompt}</pre>
        </section>
    }
}

/// Never / a date.
#[component]
fn ExpiryInput(never: RwSignal<bool>, until: RwSignal<String>) -> impl IntoView {
    view! {
        <div class="expiry-input">
            <Show when=move || !never.get()>
                <input type="date" required=true aria-label="Key expires on" prop:value=move || until.get()
                    on:input=move |ev| until.set(event_target_value(&ev))/>
            </Show>
            <label class="check-inline">
                <input type="checkbox" prop:checked=move || never.get() on:change=move |ev| never.set(event_target_checked(&ev))/>
                "Never expires"
            </label>
        </div>
    }
}

fn expiry_value(never: RwSignal<bool>, until: RwSignal<String>) -> Result<Option<i64>, &'static str> {
    if never.get_untracked() {
        return Ok(None);
    }
    date_to_ms(&until.get_untracked()).map(Some).ok_or("Pick an expiry date, or tick “Never expires”")
}

/// A bot's page: rename, role, a new key with a new expiry, revoke, delete.
#[component]
pub fn BotDetail() -> impl IntoView {
    let ctx = ctx();
    let d = data();
    let params = use_params_map();
    let bot_id = Memo::new(move |_| params.read().get("id").unwrap_or_default());
    let bot = RwSignal::new(None::<BotInfo>);
    let missing = RwSignal::new(false);
    let version = RwSignal::new(0u64);
    let name = RwSignal::new(String::new());
    let never = RwSignal::new(false);
    let until = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let show = move |b: BotInfo| {
        name.set(b.name.clone());
        bot.set(Some(b));
    };
    Effect::new(move |_| {
        let id = bot_id.get();
        let _ = version.get();
        if until.get_untracked().is_empty() {
            until.set(default_expiry());
        }
        spawn_local(async move {
            match api::get::<BotInfo>(&format!("/bots/{}", api::enc(&id))).await {
                Ok(b) => {
                    show(b);
                    missing.set(false);
                }
                Err(e) if e.status == 404 => missing.set(true),
                Err(e) => ctx.error(&e),
            }
        });
    });
    let url = move |tail: &str| format!("/bots/{}{tail}", api::enc(&bot_id.get_untracked()));
    let rename = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let req = BotRename { name: name.get_untracked() };
        if bot.with_untracked(|b| b.as_ref().is_some_and(|b| b.name == req.name.trim())) {
            return;
        }
        let u = url("");
        run(Box::pin(async move { api::put::<_, BotInfo>(&u, &req).await }), "Bot renamed", move |b| show(b));
    };
    let set_role = move |role: Option<Role>| {
        let Some(b) = bot.get_untracked() else { return };
        let Some(role) = role else { return };
        let u = format!("/admin/inboxes/{}/members", b.inbox_id);
        let req = RoleChange { email: b.email, role: Some(role) };
        run(Box::pin(async move { api::put::<_, AdminInbox>(&u, &req).await }), "Role updated", move |_| version.update(|v| *v += 1));
    };
    let generate = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let expires_at = match expiry_value(never, until) {
            Ok(v) => v,
            Err(m) => return ctx.toast(m, None),
        };
        let had_key = bot.with_untracked(|b| b.as_ref().is_some_and(|b| b.key.is_some()));
        let u = url("/key");
        let go = move || {
            let u = u.clone();
            busy.set(true);
            spawn_local(async move {
                match api::post::<_, BotKeyIssued>(&u, &BotKeyRequest { expires_at }).await {
                    Ok(k) => {
                        ctx.toast("New key generated", None);
                        show(k.bot.clone());
                        d.bot_key.set(Some(k));
                    }
                    Err(e) => ctx.error(&e),
                }
                busy.set(false);
            });
        };
        if had_key {
            ctx.ask(
                "Replace the key?",
                "The current key stops working at once. The new key comes with the expiry you picked; whatever uses the old key needs the new one.",
                "Generate new key",
                go,
            );
        } else {
            go();
        }
    };
    let revoke = move |_| {
        let u = url("/key");
        ctx.ask("Revoke the key?", "The bot can't reach PoPosta until someone generates a new key.", "Revoke key", move || {
            let u = u.clone();
            spawn_local(async move {
                match api::delete::<BotInfo>(&u).await {
                    Ok(b) => {
                        ctx.toast("Key revoked", None);
                        d.bot_key.set(None);
                        show(b);
                    }
                    Err(e) => ctx.error(&e),
                }
            });
        });
    };
    let navigate = use_navigate();
    let delete_bot = move |bot_name: String, back: String| {
        let u = url("");
        let navigate = navigate.clone();
        ctx.ask(format!("Delete {bot_name}?"), "Its key stops working and its own drafts are removed. This cannot be undone.", "Delete bot", move || {
            let (u, navigate, back) = (u.clone(), navigate.clone(), back.clone());
            act_then(Box::pin(async move { api::delete::<ActionResult>(&u).await }), move |ok| {
                if ok {
                    navigate(&back, Default::default());
                }
            });
        });
    };
    view! {
        <div class="admin-body">
            <Show when=move || missing.get()>
                <A href="/admin/mailboxes" attr:class="back-crumb"><i inner_html=icon("back")></i>"All mailboxes"</A>
                <div class="card empty">"This bot no longer exists, or isn't in a mailbox you manage."</div>
            </Show>
            {move || bot.get().map(|b| {
                let back = format!("/admin/mailboxes/{}", b.inbox_slug);
                let delete_bot = delete_bot.clone();
                let (bot_name, back2) = (b.name.clone(), back.clone());
                let has_key = b.key.is_some();
                let role = b.role;
                let role_in = format!("Role in {}", b.inbox_name);
                view! {
                    <A href=back attr:class="back-crumb"><i inner_html=icon("back")></i>{b.inbox_name.clone()}</A>
                    <div class="page-head">
                        <span class="avatar big-avatar bot-avatar" inner_html=icon("bot")></span>
                        <div><h1>{b.name.clone()}" "{key_status(b.key.as_ref())}</h1>
                            <small>{format!("Bot in {} · created {}{}", b.inbox_address, util::full_time(b.created_at), b.created_by.as_ref().map(|n| format!(" by {n}")).unwrap_or_default())}</small></div>
                        <span class="muted">{role.label()}</span>
                    </div>
                    {move || d.bot_key.get().filter(|k| k.bot.id == bot_id.get()).map(|k| view! {
                        <KeyReveal issued=k on_done=Callback::new(move |_| d.bot_key.set(None))/>
                    })}
                    <section class="card">
                        <div class="card-head">
                            <h2>"Key"</h2>
                            {has_key.then(|| view! { <button class="icon-text danger" on:click=revoke><i inner_html=icon("trash")></i>"Revoke key"</button> })}
                        </div>
                        {match b.key.clone() {
                            Some(k) => view! {
                                <table class="kv">
                                    <tr><th>"Key"</th><td><code>{format!("{}…", k.prefix)}</code>" "<span class="muted">"(the rest was shown once)"</span></td></tr>
                                    <tr><th>"Generated"</th><td>{format!("{}{}", util::full_time(k.created_at), k.created_by.clone().map(|n| format!(" by {n}")).unwrap_or_default())}</td></tr>
                                    <tr><th>"Expiry"</th><td>{expiry_text(&k)}</td></tr>
                                    <tr><th>"Last used"</th><td>{k.last_used.map(util::full_time).unwrap_or_else(|| "Never".into())}</td></tr>
                                </table>
                            }.into_any(),
                            None => view! { <p class="muted">"No key: the bot can't reach PoPosta. Generate one to use it."</p> }.into_any(),
                        }}
                        <form class="key-form" on:submit=generate>
                            <span class="field-label">{if has_key { "Replace with a new key that expires on" } else { "New key that expires on" }}</span>
                            <ExpiryInput never until/>
                            <button class="primary" type="submit" prop:disabled=move || busy.get()><i inner_html=icon("key")></i>{if has_key { "Generate new key" } else { "Generate key" }}</button>
                        </form>
                        <p class="hint">"Like any secure API key, the key and its expiry are made together and can't be changed afterwards. A new key replaces the old one at once and is shown only once."</p>
                    </section>
                    <section class="card">
                        <h2>"Name and role"</h2>
                        <form class="inline-form" on:submit=rename>
                            <input required=true maxlength="80" aria-label="Bot name" prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev))/>
                            <button class="icon-text" type="submit">"Rename"</button>
                        </form>
                        <div class="field role-field">
                            <span class="field-label">{role_in}</span>
                            <select aria-label="Role" on:change=move |ev| set_role(Role::parse(&event_target_value(&ev)))>
                                {Role::BOT.into_iter().map(|r| view! { <option value=r.as_str() selected=r == role>{r.label()}</option> }).collect_view()}
                            </select>
                        </div>
                        <p class="hint">"A bot belongs to this one mailbox. It can be Viewer, Drafter or User, never Manager."</p>
                    </section>
                    <section class="card danger-zone">
                        <h2>"Delete bot"</h2>
                        <p class="hint">"Its key stops working and its own drafts are removed. Mail it sent and the audit log stay."</p>
                        <button class="icon-text danger" on:click=move |_| delete_bot(bot_name.clone(), back2.clone())><i inner_html=icon("trash")></i>"Delete bot"</button>
                    </section>
                    <section class="card"><RolesHelp/></section>
                }
            })}
        </div>
    }
}

/// How bots reach PoPosta, next to the roles help, with a prompt to paste
/// into an AI assistant.
#[component]
pub fn BotApiHelp() -> impl IntoView {
    let ctx = ctx();
    // The browser's address; set after hydration so the server render matches.
    let origin = RwSignal::new(String::from("https://poposta.example"));
    Effect::new(move |_| {
        #[cfg(feature = "hydrate")]
        if let Some(o) = web_sys::window().and_then(|w| w.location().origin().ok()) {
            origin.set(o);
        }
    });
    let prompt = move || {
        bot_prompt(&origin.get(), "BOT NAME", "MAILBOX", "MAILBOX ADDRESS", None, "PASTE_THE_BOT_KEY_HERE", "expires on the date shown in PoPosta")
    };
    view! {
        <details class="roles-help">
            <summary><i inner_html=icon("bot")></i>"Bots, the API and AI assistants"</summary>
            <ol class="steps">
                <li>"On a mailbox's page, switch the add box to "<b>"Add bot"</b>": give it a name, a role (Viewer, Drafter or User) and a key expiry. Each bot belongs to that one mailbox; a mailbox can have several."</li>
                <li>"Copy the key, or the ready-made prompt for your AI assistant, right away: it's shown only once. Click the bot in the members list to rename it, change its role or generate a new key with a new expiry."</li>
                <li>"Send the key as "<code>"Authorization: Bearer ppb_…"</code>" with every request."</li>
                <li>"Programs use the JSON API at "<code>"/api/v1"</code>"; AI agents (Claude, ChatGPT and other MCP clients) connect to "<code>"/mcp"</code>" over HTTP."</li>
            </ol>
            <div class="prompt-head">
                <b>"Prompt for ChatGPT or Claude"</b>
                <button class="icon" data-tip="Copy prompt" aria-label="Copy prompt" on:click=move |_| { crate::ui::copy_text(&prompt()); ctx.toast("Prompt copied", None); }>
                    <i inner_html=icon("copy")></i></button>
            </div>
            <p class="hint">"Replace BOT NAME, MAILBOX (its short name, e.g. support), MAILBOX ADDRESS and the key, then send it to your assistant. A new key comes with this prompt already filled in. The assistant must be able to reach this server over the network."</p>
            <pre class="ai-prompt">{prompt}</pre>
            <p><a class="icon-text" href="/api/docs" rel="external" target="_blank"><i inner_html=icon("external")></i>"API and MCP documentation"</a></p>
        </details>
    }
}

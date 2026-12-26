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
        // Pages use the address (it has the domain); slugs and ids still work.
        self.overview.with(|o| o.as_ref().and_then(|o| o.inboxes.iter().find(|i| i.address.eq_ignore_ascii_case(slug) || i.slug == slug || i.id == slug).cloned()))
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
                let active = p == href || p.starts_with(&format!("{href}/")) || (href == "/admin/mailboxes" && (p == "/admin" || p == "/admin/domains"));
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
                <a class="brand" href="/"><span class="brand-icon" inner_html=util::LOGO></span><span>"PoPosta"</span><span class="admin-badge">"Admin"</span></a>
                <a class="nav-button back-link" href="/"><i inner_html=icon("back")></i><span>"Back to mail"</span></a>
                <nav>
                    {link("/admin/mailboxes", "inbox", "Mailboxes")}
                    <Show when=is_admin>
                        {link("/admin/users", "users", "Users")}
                        {link("/admin/bots", "bot", "Bots and API keys")}
                        {link("/admin/work-hours", "clock", "Working hours")}
                        {link("/admin/system", "server", "System settings")}
                        {link("/admin/backup", "archive", "Backup")}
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
                        on:click=move |_| menu_open.update(|m| *m = !*m)><i inner_html=icon("menu")></i>
                        <span class="brand admin-brand"><span class="brand-icon" inner_html=util::LOGO></span><span>"PoPosta"</span><span class="admin-badge">"Admin"</span></span></button>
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
    // Disk space and each mailbox's size (Stalwart keeps the sizes; the
    // server reads them every 15 minutes, so this is cheap even for big ones).
    let usage = RwSignal::new(None::<StorageOverview>);
    Effect::new(move |_| {
        let _ = d.version.get();
        spawn_local(async move {
            if let Ok(u) = api::get::<StorageOverview>("/admin/storage").await {
                usage.set(Some(u));
            }
        });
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

    // Every mailbox, for a domain's catch-all: it may deliver to one on another domain.
    let all_mailboxes = move || {
        let mut all: Vec<(String, String)> =
            d.overview.get().map(|o| o.inboxes).unwrap_or_default().into_iter().map(|i| (i.address, i.display_name)).collect();
        all.sort();
        all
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
            {move || usage.get().filter(|u| !u.disks.is_empty()).map(|u| view! {
                <section class="card storage-card">
                    <div class="disk-list">
                        {u.disks.into_iter().map(|k| view! { <crate::health::DiskMeter disk=k/> }).collect_view()}
                    </div>
                    {u.measured_at.map(|t| view! { <small class="muted">{format!("Mailbox sizes as of {}", util::full_time(t))}</small> })}
                </section>
            })}
            {move || groups().into_iter().map(|(name, list, info)| view! {
                <DomainSection name inboxes=list info all=all_mailboxes() is_admin usage on_change=changed/>
            }).collect_view()}
            <Show when=move || is_admin.get()>
                <crate::retention::RetentionCard/>
            </Show>
        </div>
    }
}

#[component]
fn DomainSection(name: String, inboxes: Vec<AdminInbox>, info: Option<DomainInfo>, all: Vec<(String, String)>, is_admin: Memo<bool>, usage: RwSignal<Option<StorageOverview>>, on_change: Callback<()>) -> impl IntoView {
    let ctx = ctx();
    let d = data();
    let navigate = use_navigate();
    let row_nav = navigate.clone();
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
                    navigate(&format!("/admin/mailboxes/{}", i.address), Default::default());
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
            if let Some(c) = &i.catch_all {
                parts.push(format!("catch-all to {c}"));
            }
        }
        parts.join(" · ")
    };
    let zone = info.as_ref().map(|i| i.dns_zone.clone()).unwrap_or_default();
    // The records as an importable zone file, built here so the buttons need
    // no request of their own.
    let zone_text = poposta_core::zone::file(&name, &zone);
    let zone_href = crate::ui::text_data_url(&zone_text);
    let sections = poposta_core::zone::sections(&name, &zone);
    let zone_file_name = format!("{}.zone.txt", name.to_lowercase());
    let has_info = info.is_some();
    let catch_all = info.as_ref().and_then(|i| i.catch_all.clone()).unwrap_or_default();
    // A catch-all to an address that is not a mailbox (set in Stalwart) stays listed.
    let mut targets = all;
    if !catch_all.is_empty() && !targets.iter().any(|(a, _)| a.eq_ignore_ascii_case(&catch_all)) {
        targets.insert(0, (catch_all.clone(), String::new()));
    }
    let set_catch_all = move |ev: leptos::ev::Event| {
        let value = event_target_value(&ev);
        let req = CatchAllRequest { mailbox: (!value.is_empty()).then_some(value) };
        let url = format!("/admin/domains/{}/catch-all", api::enc(&domain.get_value()));
        spawn_local(async move {
            match api::put::<_, ActionResult>(&url, &req).await {
                Ok(r) => {
                    ctx.toast(r.message, None);
                    on_change.run(());
                }
                Err(e) => {
                    ctx.error(&e);
                    on_change.run(());
                }
            }
        });
    };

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
            <Show when=move || is_admin.get() && has_info>
                <div class="catch-all">
                    <label>"Catch-all"
                        <select aria-label=format!("Catch-all mailbox for {}", domain.get_value()) on:change=set_catch_all>
                            <option value="" selected=catch_all.is_empty()>"Off: unknown addresses bounce"</option>
                            {targets.iter().map(|(a, n)| view! {
                                <option value=a.clone() selected=a.eq_ignore_ascii_case(&catch_all)>
                                    {if n.is_empty() { a.clone() } else { format!("{n} ({a})") }}
                                </option>
                            }).collect_view()}
                        </select>
                    </label>
                    <small class="hint">{format!("Mail to any address @{} that is not a mailbox or alias goes to the chosen mailbox. Expect more spam: senders guess addresses.", domain.get_value())}</small>
                </div>
            </Show>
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
                            let members = i.members.iter().filter(|m| !m.pending && !m.bot).count();
                            let pending = i.members.iter().filter(|m| m.pending).count();
                            let inbox_id = i.id.clone();
                            let row_usage = move || usage.with(|u| u.as_ref().and_then(|u| u.mailboxes.iter().find(|m| m.inbox_id == inbox_id).cloned()));
                            let health_url = format!("/i/{}/health", i.slug);
                            let nav = row_nav.clone();
                            view! {
                                <A href=format!("/admin/mailboxes/{}", i.address) attr:class="list-row">
                                    <MailboxMark mark=poposta_core::display::initials(&i.display_name) icon=i.icon.clone()/>
                                    <span class="menu-copy">
                                        <b>{i.display_name.clone()}</b>
                                        <small>{std::iter::once(i.address.clone()).chain(i.aliases.iter().map(|a| a.address.clone())).collect::<Vec<_>>().join(", ")}</small>
                                    </span>
                                    <span class="muted">{format!("{members} member{}{}", if members == 1 { "" } else { "s" }, if pending > 0 { format!(", {pending} invited") } else { String::new() })}</span>
                                    {move || row_usage().map(|m| {
                                        let (class, label) = match m.status {
                                            HealthStatus::Fail => ("status-dot fail", "Server health: problem"),
                                            HealthStatus::Warn => ("status-dot warn", "Server health: needs attention"),
                                            _ => ("status-dot ok", "Server health: OK"),
                                        };
                                        let nav = nav.clone();
                                        let url = health_url.clone();
                                        view! {
                                            <span class="mailbox-size">{m.bytes.map(util::human_size).unwrap_or_else(|| "–".into())}</span>
                                            <button class="health-link" type="button" aria-label=label title=label
                                                on:click=move |ev| { ev.prevent_default(); ev.stop_propagation(); nav(&url, Default::default()); }>
                                                <span class=class></span>
                                            </button>
                                        }
                                    })}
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
                        <span class="dns-actions">
                            <button class="icon-text" on:click={ let z = zone_text.clone(); move |_| { crate::ui::copy_text(&z); ctx.toast("DNS records copied", None); } }>"Copy all"</button>
                            <a class="icon-text" href=zone_href.clone() download=zone_file_name.clone() rel="external"
                                title="A zone file (BIND format) to import at DNS providers such as Cloudflare or Hostinger">"Download zone file"</a>
                        </span>
                    </div>
                    <p class="hint">"Some DNS providers (Hostinger, for one) cut TXT values at the first “;” when they import a zone file. After an import, check the TXT records: Server health shows the ones that came through wrong, and the copy button next to each value gives it ready to enter by hand."</p>
                    <div class="table-wrap">
                        <table class="dns-records">
                            <colgroup><col class="dns-name-col"/><col class="dns-type-col"/><col/><col class="dns-copy-col"/></colgroup>
                            <thead><tr><th>"Name"</th><th>"Type"</th><th>"Value"</th><th></th></tr></thead>
                            <tbody>
                                {sections.iter().map(|sec| view! {
                                    <tr class="group-row"><th colspan="4">{sec.title}</th></tr>
                                    // Records left out of the file (TLSA, one per port and
                                    // certificate) would only crowd the list: a count is enough.
                                    {sec.left_out.then(|| view! {
                                        <tr><td colspan="4" class="muted">{format!("{} records, listed as comments in the zone file.", sec.records.len())}</td></tr>
                                    })}
                                    {sec.records.iter().filter(|_| !sec.left_out).map(|(n, t, v)| {
                                        let copy = v.clone();
                                        view! {
                                            <tr>
                                                <td class="dns-name">{n.split_inclusive('.').map(|p| view! { {p.to_string()}<wbr/> }).collect_view()}</td>
                                                <td>{t.clone()}</td>
                                                <td class="dns-value">{v.clone()}</td>
                                                <td><button class="icon" data-tip="Copy value" aria-label=format!("Copy the {t} value for {n}")
                                                    on:click=move |_| { crate::ui::copy_text(&copy); ctx.toast("Value copied", None); }>
                                                    <i inner_html=icon("copy")></i></button></td>
                                            </tr>
                                        }
                                    }).collect_view()}
                                }).collect_view()}
                            </tbody>
                        </table>
                    </div>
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
    let adding_alias = RwSignal::new(false);
    let alias_domain = StoredValue::new(inbox.address.rsplit_once('@').map(|(_, d)| d.to_string()).unwrap_or_default());
    let invite_emails = RwSignal::new(String::new());
    let invite_role = RwSignal::new(Role::User);
    let signature_body = RwSignal::new(inbox.signature.clone());
    let sig_area = NodeRef::<leptos::html::Textarea>::new();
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
        adding_alias.set(false);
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
                <div class="card-head">
                    <h2>"Addresses"</h2>
                    <Show when=move || is_admin.get()>
                        <button class="icon-text" on:click=move |_| adding_alias.set(true)><i inner_html=icon("plus")></i>"Add address"</button>
                    </Show>
                </div>
                <p class="hint">"Each address can send with its own display name. The main address uses the mailbox name (click it at the top to change)."</p>
                <ul class="address-list">
                    <li class="address-row">
                        <div class="address-main">
                            <div class="address-line"><b>{inbox.address.clone()}</b><span class="chip primary-chip">"Main"</span></div>
                            <small class="muted">"Sends as "{move || display.get()}</small>
                        </div>
                    </li>
                    {inbox.aliases.iter().map(|a| {
                        let addr = a.address.clone();
                        let addr2 = a.address.clone();
                        view! {
                            <li class="address-row">
                                <div class="address-main">
                                    <div class="address-line"><b>{a.address.clone()}</b></div>
                                    <label class="sends-as"><small class="muted">"Sends as"</small>
                                        <input class="inline-input" placeholder=move || format!("{} (mailbox name)", display.get()) value=a.display_name.clone().unwrap_or_default()
                                            aria-label=format!("Display name for {}", a.address)
                                            on:change=move |ev| rename_alias(addr.clone(), event_target_value(&ev))/></label>
                                </div>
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
                            </li>
                        }
                    }).collect_view()}
                </ul>
                <Show when=move || adding_alias.get()>
                    <div class="backdrop" on:click=move |_| adding_alias.set(false)></div>
                    <div class="dialog" role="dialog" aria-modal="true" aria-label="Add address"
                        on:keydown=move |ev| if ev.key() == "Escape" { adding_alias.set(false) }>
                        <header class="dialog-head">
                            <h2>"Add address"</h2>
                            <button class="icon" aria-label="Close dialog" on:click=move |_| adding_alias.set(false)><i inner_html=icon("close")></i></button>
                        </header>
                        <div class="dialog-body">
                            <form on:submit=add_alias>
                                <label>"Address"
                                    // Same domain only: type the part before @.
                                    <span class="local-part">
                                        <input type="text" required=true placeholder="name" autocomplete="off" autofocus=true aria-label="New address (part before @)"
                                            prop:value=move || alias.get()
                                            on:input=move |ev| alias.set(event_target_value(&ev).split('@').next().unwrap_or("").trim().to_string())/>
                                        <span class="domain-suffix">{format!("@{}", alias_domain.get_value())}</span>
                                    </span>
                                    <small class="muted">"Mail sent to it arrives in this mailbox."</small>
                                </label>
                                <label>"Display name when sending"
                                    <input placeholder=move || format!("{} (mailbox name)", display.get()) prop:value=move || alias_name.get() on:input=move |ev| alias_name.set(event_target_value(&ev))/>
                                </label>
                                <div class="dialog-actions">
                                    <button class="primary" type="submit" disabled=move || alias.with(|a| a.is_empty())>"Add address"</button>
                                    <button type="button" on:click=move |_| adding_alias.set(false)>"Cancel"</button>
                                </div>
                            </form>
                        </div>
                    </div>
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

            <crate::retention::RetentionCard slug=inbox.slug.clone()/>

            <section class="card">
                <h2>"Members"</h2>
                <div class="table-wrap">
                <table class="members">
                    <thead><tr><th>"Member"</th><th>"Role"</th><th>"Last active"</th><th></th></tr></thead>
                    <tbody>
                        {inbox.members.iter().filter(|m| !m.bot).map(|m| {
                            let email = m.email.clone();
                            let email2 = m.email.clone();
                            let role = m.role;
                            let last = match m.last_active {
                                Some(t) => util::day_label(t),
                                None if m.pending => "—".into(),
                                None => "Never".into(),
                            };
                            let remove = move |_| set_role(email2.clone(), None);
                            view! {
                                <tr>
                                    <td>
                                        {match &m.person {
                                            Some(p) => view! { <span class="person"><crate::ui::Avatar person=p.clone()/><span><b>{p.name.clone()}</b><small>{p.email.clone()}</small></span></span> }.into_any(),
                                            None => view! { <span class="person"><span class="avatar">"?"</span><span><b>{m.email.clone()}</b><small>"Invited — joins on first sign-in"</small></span></span> }.into_any(),
                                        }}
                                    </td>
                                    <td>
                                        <select on:change=move |ev| set_role(email.clone(), Role::parse(&event_target_value(&ev)))>
                                            {Role::ALL.iter().copied().map(|r| view! {
                                                <option value=r.as_str() selected=r == role>{r.label()}</option>
                                            }).collect_view()}
                                        </select>
                                    </td>
                                    <td class="muted nowrap">{last}</td>
                                    <td><button class="icon" data-tip="Remove from mailbox" aria-label="Remove" on:click=remove><i inner_html=icon("trash")></i></button></td>
                                </tr>
                            }
                        }).collect_view()}
                    </tbody>
                </table>
                </div>
                <div class="add-people-box">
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
                <small class="hint">"Pick people from the list or type any email address; separate several with commas. People who already use PoPosta get access at once. Anyone else gets an invitation email from this mailbox: to sign in, they need an account at your sign-in provider with exactly that email address, marked as verified."</small>
                </div>
                <div class="help-block"><RolesHelp/></div>
            </section>

            <MailboxBots inbox_id=inbox.id.clone() is_admin/>

            <form class="card sig-form" on:submit=save_signature>
                <h2>"Signature"</h2>
                <p class="hint">"One signature per mailbox. New messages start with it; each person can switch to their own custom signature in the top-right menu."</p>
                <textarea node_ref=sig_area prop:value=move || signature_body.get() on:input=move |ev| signature_body.set(event_target_value(&ev)) placeholder="Best regards,\n{{name}}\n{{inbox}}"></textarea>
                <crate::dialogs::PlaceholderHelp target=sig_area value=signature_body/>
                <div class="sig-preview-box">
                    <small>"Preview (as it would look for you)"</small>
                    <pre>{sig_preview}</pre>
                </div>
                <div class="dialog-actions"><button class="primary" type="submit">"Save signature"</button></div>
            </form>

            <crate::workhours::WorkHoursCard slug=inbox.slug.clone()/>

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
    /// Roles to offer (bots can't be Managers).
    #[prop(default = &Role::ALL)]
    choices: &'static [Role],
    /// What "no role here" means, e.g. "Same as every mailbox (Drafter)".
    #[prop(optional, into)]
    none_label: Option<Signal<String>>,
) -> impl IntoView {
    let none_label = none_label.unwrap_or_else(|| Signal::derive(|| "No access".to_string()));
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
                                        <option value="" selected=role.is_none()>{move || none_label.get()}</option>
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
                    <p class="hint">"Someone who already uses PoPosta gets access at once. Anyone else gets an invitation email from the first mailbox below, and gets these mailboxes when they first sign in. PoPosta has no passwords of its own: they need an account at your sign-in provider with exactly this email address, marked as verified. Create it there first if they don't have one."</p>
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
    let step = |name: &'static str, plus: bool, can: &'static [&'static str], cant: Option<&'static str>| {
        view! {
            <div class="role-step">
                <div class="role-name">{name}</div>
                {plus.then(|| view! { <div class="role-plus">"Everything above, plus:"</div> })}
                <ul>{can.iter().map(|c| view! { <li>{*c}</li> }).collect_view()}</ul>
                {cant.map(|c| view! { <p class="role-cant">{c}</p> })}
            </div>
        }
    };
    view! {
        <details class="help-card" open=open>
            <summary><i inner_html=icon("help")></i>"What can each role do?"</summary>
            <div class="help-content">
                <p class="help-lead">"Everyone gets a role in each mailbox they use. Each role can do everything the one before it can, and a little more."</p>
                <div class="role-ladder">
                    {step("Viewer", false, &["Read and search the mail", "Keep their own read and unread marks"], Some("Can't write, send or change anything shared"))}
                    {step("Drafter", true, &["Write, edit and discard shared drafts", "Add attachments"], Some("Can't send: a User reviews and sends their drafts"))}
                    {step("User", true, &["Reply, send and forward", "Labels, archive, spam, trash, star", "Assign conversations", "Edit the shared signature", "Change team templates"], None)}
                    {step("Manager", true, &["Add and remove people", "Change their roles", "Rename the mailbox, plus-address labels", "Delete forever from Trash (after the retention period)"], None)}
                </div>
                <div class="role-global">
                    <div><span class="role-name">"PoPosta admin"</span><span class="chip small-chip">"whole system"</span></div>
                    <p>"Creates mailboxes and domains, manages every person, bot and API key, the sign-in settings and the audit log. An admin reads a mailbox's mail only if they are also a member of it."</p>
                </div>
                <p class="help-note"><i inner_html=icon("bot")></i>"Bots get the same roles (never Manager); see Admin → Bots and API keys."</p>
            </div>
        </details>
    }
}

// ---------------------------------------------------------------------------
// System settings
// ---------------------------------------------------------------------------

/// Working hours of all mailboxes, and which mailboxes have their own.
#[component]
pub fn WorkHoursPage() -> impl IntoView {
    let d = data();
    let reload = RwSignal::new(0u32);
    // (mailbox, its hours) for every mailbox: follows all mailboxes, or its own.
    let rows = RwSignal::new(None::<Vec<(AdminInbox, Option<WorkHours>)>>);
    Effect::new(move |_| {
        let _ = reload.get();
        let Some(list) = d.overview.get().map(|o| o.inboxes) else { return };
        spawn_local(async move {
            let mut out = Vec::new();
            for i in list {
                let w = api::get::<WorkHours>(&format!("/inboxes/{}/work-hours", api::enc(&i.slug))).await.ok();
                out.push((i, w));
            }
            out.sort_by(|a, b| a.0.address.cmp(&b.0.address));
            rows.set(Some(out));
        });
    });
    view! {
        <div class="admin-body">
            <div class="page-head"><h1>"Working hours"</h1></div>
            <p class="hint">"Response times in the statistics count only working time. Every mailbox follows these hours unless it has its own."</p>
            <crate::workhours::WorkHoursCard on_saved=Callback::new(move |_| reload.update(|n| *n += 1))/>
            <section class="card">
                <h2>"Mailboxes"</h2>
                {move || match rows.get() {
                    None => view! { <p class="muted">"Loading…"</p> }.into_any(),
                    Some(list) if list.is_empty() => view! { <p class="muted">"No mailboxes yet."</p> }.into_any(),
                    Some(list) => view! {
                        <ul class="address-list">
                            {list.into_iter().map(|(i, w)| {
                                let what = match &w {
                                    Some(w) if w.source == WorkHoursSource::Own => crate::workhours::describe(w),
                                    Some(w) if w.source == WorkHoursSource::Server => "Follows the working hours of all mailboxes".to_string(),
                                    Some(_) => "No working hours (wall-clock time)".to_string(),
                                    None => "Could not be loaded".to_string(),
                                };
                                let own = w.as_ref().is_some_and(|w| w.source == WorkHoursSource::Own);
                                view! {
                                    <li class="address-row">
                                        <A href=format!("/admin/mailboxes/{}", i.address)><b>{i.address.clone()}</b></A>
                                        <span class=if own { "small" } else { "muted small" }>{what}</span>
                                    </li>
                                }
                            }).collect_view()}
                        </ul>
                    }.into_any(),
                }}
            </section>
        </div>
    }
}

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
                                "setup" => "Not set up yet: enter your provider above, press Save and test sign-in, and sign in with your own account. The first person who signs in becomes the PoPosta admin.".to_string(),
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
                            <li>"You are sent to the provider to sign in once. The new settings go live only if that works and you sign in as a PoPosta admin, so a typo can't lock anyone out. On a new install there is no admin yet: the first person who signs in becomes it."</li>
                            <li>"After changing something at the provider, click "<b>"Test sign-in"</b>" to check it again. The result is kept under "<b>"Last test"</b>"."</li>
                        </ol>
                        <p class="hint">"People are keyed by issuer + subject; after a provider change they are re-linked by verified email on their next sign-in, and current sessions stay signed in. If sign-in ever breaks, run "<code>"poposta-server sign-in-link"</code>" on the server (in Docker: "<code>"docker exec poposta poposta-server sign-in-link"</code>") for a one-time admin link, or set "<code>"POPOSTA_AUTH_FROM_ENV=true"</code>" in poposta.env and restart to fall back to the values there."</p>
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

/// What a bot may do: a role in every mailbox, roles in chosen mailboxes,
/// and admin permissions.
#[component]
fn BotAccessEditor(all: RwSignal<Option<Role>>, picks: RwSignal<Vec<(String, Role)>>, scopes: RwSignal<Vec<BotScope>>) -> impl IntoView {
    let pick = Callback::new(move |(inbox_id, role): (String, Option<Role>)| {
        picks.update(|p| {
            p.retain(|(id, _)| *id != inbox_id);
            if let Some(r) = role {
                p.push((inbox_id, r));
            }
        });
    });
    let full = move || scopes.with(|s| s.contains(&BotScope::Admin));
    let toggle = move |scope: BotScope, on: bool| {
        scopes.update(|s| {
            s.retain(|x| *x != scope);
            if on {
                s.push(scope);
                s.sort();
            }
        });
    };
    view! {
        <div class="bot-access">
            <div class="field">
                <b class="field-title">"Mailboxes"</b>
                <label class="all-mailboxes">
                    <span>"In every mailbox, new ones included"</span>
                    <select aria-label="Role in every mailbox" on:change=move |ev| all.set(Role::parse(&event_target_value(&ev)))>
                        <option value="" selected=move || all.get().is_none()>"No access"</option>
                        {Role::BOT.into_iter().map(|r| view! { <option value=r.as_str() selected=move || all.get() == Some(r)>{r.label()}</option> }).collect_view()}
                    </select>
                </label>
                <p class="hint">"Or give it a role mailbox by mailbox; a role picked here wins over the one for every mailbox."</p>
                <MailboxRoles current=Signal::derive(move || picks.get()) on_change=pick choices=&Role::BOT
                    none_label=Signal::derive(move || match all.get() { Some(r) => format!("Same as every mailbox ({})", r.label()), None => "No access".into() })/>
            </div>
            <div class="field">
                <b class="field-title">"Admin permissions"</b>
                <div class="scope-list">
                    {BotScope::ALL.into_iter().map(|sc| view! {
                        <label class="check-row" class:dimmed=move || sc != BotScope::Admin && full()>
                            <input type="checkbox" aria-label=sc.label()
                                prop:checked=move || scopes.with(|s| s.contains(&sc)) || (sc != BotScope::Admin && full())
                                prop:disabled=move || sc != BotScope::Admin && full()
                                on:change=move |ev| toggle(sc, event_target_checked(&ev))/>
                            <span><b>{sc.label()}</b><small>{sc.help()}</small></span>
                        </label>
                    }).collect_view()}
                </div>
                <p class="hint">"Without admin permissions the bot only works in its mailboxes. Only PoPosta admins (people, or bots with full admin) manage bots and keys."</p>
            </div>
        </div>
    }
}

fn picks_of(b: &BotInfo) -> Vec<(String, Role)> {
    b.mailboxes.iter().map(|m| (m.inbox_id.clone(), m.role)).collect()
}

fn mailbox_roles(picks: Vec<(String, Role)>) -> Vec<BotMailboxRole> {
    picks.into_iter().map(|(inbox_id, role)| BotMailboxRole { inbox_id, role }).collect()
}

/// The bots that reach this mailbox: name and what they may do here.
#[component]
fn MailboxBots(inbox_id: String, is_admin: Memo<bool>) -> impl IntoView {
    let bots = RwSignal::new(None::<Vec<MailboxBot>>);
    Effect::new(move |_| {
        let url = format!("/admin/inboxes/{}/bots", api::enc(&inbox_id));
        spawn_local(async move {
            if let Ok(b) = api::get::<Vec<MailboxBot>>(&url).await {
                bots.set(Some(b));
            }
        });
    });
    view! {
        <section class="card mailbox-bots">
            <div class="card-head">
                <h2>"Bots"</h2>
                <Show when=move || is_admin.get()>
                    <A href="/admin/bots" attr:class="icon-text"><i inner_html=icon("key")></i>"Manage bots and API keys"</A>
                </Show>
            </div>
            <p class="hint">"AI assistants and programs that reach this mailbox with an API key. They act under their own name."</p>
            {move || bots.get().map(|list| if list.is_empty() {
                view! { <p class="muted">"No bot can reach this mailbox."</p> }.into_any()
            } else {
                view! {
                    <ul class="bot-lines">
                        {list.into_iter().map(|b| {
                            let mut what = vec![format!("{}{}", b.role.label(), if b.everywhere { " (in every mailbox)" } else { "" })];
                            if b.scopes.contains(&BotScope::Admin) {
                                what.push("full admin".into());
                            } else if b.scopes.contains(&BotScope::Mailboxes) {
                                what.push("can change mailbox settings".into());
                            }
                            let name = b.name.clone();
                            let href = format!("/admin/bots/{}", b.id);
                            view! {
                                <li>
                                    <span class="avatar bot-avatar" inner_html=icon("bot")></span>
                                    {if is_admin.get_untracked() {
                                        view! { <A href=href><b>{name}</b></A> }.into_any()
                                    } else {
                                        view! { <b>{name}</b> }.into_any()
                                    }}
                                    <span class="bot-what">{what.join(" · ")}</span>
                                    {(!b.active).then(|| view! { <span class="chip warn-chip small-chip">"No working key"</span> })}
                                </li>
                            }
                        }).collect_view()}
                    </ul>
                }.into_any()
            })}
        </section>
    }
}

/// One line per bot: name, key state and what it may do.
fn bot_rows(list: Vec<BotInfo>) -> impl IntoView {
    view! {
        <div class="list-card">
            {list.into_iter().map(|b| view! {
                <A href=format!("/admin/bots/{}", b.id) attr:class="list-row bot-list-row">
                    <span class="avatar bot-avatar" inner_html=icon("bot")></span>
                    <span class="menu-copy">
                        <b>{b.name.clone()}" "{key_status(b.key.as_ref())}</b>
                        <small>{b.summary()}</small>
                    </span>
                    <span class="muted nowrap">{b.key.as_ref().and_then(|k| k.last_used).map(|t| format!("Used {}", util::list_time(t))).unwrap_or_else(|| "Not used yet".into())}</span>
                </A>
            }).collect_view()}
        </div>
    }
}

/// Admin → Bots and API keys: every bot, and a new one.
#[component]
pub fn BotsPage() -> impl IntoView {
    let ctx = ctx();
    let d = data();
    let list = RwSignal::new(None::<Vec<BotInfo>>);
    let version = RwSignal::new(0u64);
    Effect::new(move |_| {
        let _ = version.get();
        spawn_local(async move {
            match api::get::<Vec<BotInfo>>("/admin/bots").await {
                Ok(l) => list.set(Some(l)),
                Err(e) => ctx.error(&e),
            }
        });
    });
    let creating = RwSignal::new(false);
    let name = RwSignal::new(String::new());
    let all = RwSignal::new(None::<Role>);
    let picks = RwSignal::new(Vec::<(String, Role)>::new());
    let scopes = RwSignal::new(Vec::<BotScope>::new());
    let never = RwSignal::new(false);
    let until = RwSignal::new(default_expiry());
    let busy = RwSignal::new(false);
    let create = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let expires_at = match expiry_value(never, until) {
            Ok(v) => v,
            Err(m) => return ctx.toast(m, None),
        };
        let req = BotCreate {
            name: name.get_untracked(),
            all_mailboxes: all.get_untracked(),
            mailboxes: mailbox_roles(picks.get_untracked()),
            scopes: scopes.get_untracked(),
            expires_at,
        };
        busy.set(true);
        spawn_local(async move {
            match api::post::<_, BotKeyIssued>("/admin/bots", &req).await {
                Ok(k) => {
                    ctx.toast("Bot created", None);
                    d.bot_key.set(Some(k));
                    creating.set(false);
                    name.set(String::new());
                    all.set(None);
                    picks.set(vec![]);
                    scopes.set(vec![]);
                    version.update(|v| *v += 1);
                    d.reload();
                }
                Err(e) => ctx.error(&e),
            }
            busy.set(false);
        });
    };
    view! {
        <div class="admin-body">
            <div class="page-head">
                <h1>"Bots and API keys"</h1>
                <span class="muted">{move || list.with(|l| l.as_ref().map(|l| format!("{} bot{}", l.len(), if l.len() == 1 { "" } else { "s" }))).unwrap_or_default()}</span>
                <button class="primary" on:click=move |_| creating.update(|c| *c = !*c)><i inner_html=icon("plus")></i>"New bot"</button>
            </div>
            <p class="hint">"A bot is an API key with a name: an AI assistant or a program reaches PoPosta with it (JSON API or MCP) and everything it does shows under that name. Give each bot only what it needs, for example Drafter in one mailbox, or full admin for the assistant that sets up the system."</p>
            {move || d.bot_key.get().map(|k| view! { <KeyReveal issued=k on_done=Callback::new(move |_| d.bot_key.set(None))/> })}
            <Show when=move || creating.get()>
                <form class="card form-grid bot-form" on:submit=create>
                    <h2>"New bot"</h2>
                    <label>"Name"<input required=true autofocus=true maxlength="80" placeholder="e.g. Claude for Anna, Support triage, Setup assistant"
                        prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev))/></label>
                    <BotAccessEditor all picks scopes/>
                    <div class="field">
                        <b class="field-title">"Key expires on"</b>
                        <ExpiryInput never until/>
                    </div>
                    <div class="dialog-actions">
                        <button class="primary" type="submit" prop:disabled=move || busy.get()><i inner_html=icon("key")></i>"Create bot and key"</button>
                        <button class="icon-text" type="button" on:click=move |_| creating.set(false)>"Cancel"</button>
                    </div>
                    <small class="hint">"The key and a prompt for your AI assistant are shown once, right after you create the bot. Later you can change its access, or replace the key with a new expiry."</small>
                </form>
            </Show>
            {move || list.get().map(|l| if l.is_empty() {
                view! { <div class="card empty">"No bots yet."</div> }.into_any()
            } else {
                bot_rows(l).into_any()
            })}
            <section class="card"><BotApiHelp open=true/></section>
        </div>
    }
}

/// A bot's page: name and access, a new key with a new expiry, revoke, delete.
#[component]
pub fn BotDetail() -> impl IntoView {
    let ctx = ctx();
    let d = data();
    let params = use_params_map();
    let bot_id = Memo::new(move |_| params.read().get("id").unwrap_or_default());
    let bot = RwSignal::new(None::<BotInfo>);
    let missing = RwSignal::new(false);
    let name = RwSignal::new(String::new());
    let all = RwSignal::new(None::<Role>);
    let picks = RwSignal::new(Vec::<(String, Role)>::new());
    let scopes = RwSignal::new(Vec::<BotScope>::new());
    let never = RwSignal::new(false);
    let until = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let show = move |b: BotInfo| {
        name.set(b.name.clone());
        all.set(b.all_mailboxes);
        picks.set(picks_of(&b));
        scopes.set(b.scopes.clone());
        bot.set(Some(b));
    };
    Effect::new(move |_| {
        let id = bot_id.get();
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
    let dirty = move || {
        bot.with(|b| {
            b.as_ref().is_some_and(|b| {
                let mut p = picks.get();
                let mut q = picks_of(b);
                p.sort();
                q.sort();
                b.name != name.get().trim() || b.all_mailboxes != all.get() || p != q || b.scopes != scopes.get()
            })
        })
    };
    let save = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let req = BotUpdate {
            name: name.get_untracked(),
            all_mailboxes: all.get_untracked(),
            mailboxes: mailbox_roles(picks.get_untracked()),
            scopes: scopes.get_untracked(),
        };
        let u = url("");
        run(Box::pin(async move { api::put::<_, BotInfo>(&u, &req).await }), "Bot saved", move |b| {
            show(b);
            d.reload();
        });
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
    let delete_bot = move |bot_name: String| {
        let u = url("");
        let navigate = navigate.clone();
        ctx.ask(format!("Delete {bot_name}?"), "Its key stops working and its own drafts are removed. This cannot be undone.", "Delete bot", move || {
            let (u, navigate) = (u.clone(), navigate.clone());
            act_then(Box::pin(async move { api::delete::<ActionResult>(&u).await }), move |ok| {
                if ok {
                    d.reload();
                    navigate("/admin/bots", Default::default());
                }
            });
        });
    };
    view! {
        <div class="admin-body">
            <A href="/admin/bots" attr:class="back-crumb"><i inner_html=icon("back")></i>"Bots and API keys"</A>
            <Show when=move || missing.get()>
                <div class="card empty">"This bot no longer exists."</div>
            </Show>
            {move || bot.get().map(|b| {
                let delete_bot = delete_bot.clone();
                let bot_name = b.name.clone();
                let has_key = b.key.is_some();
                view! {
                    <div class="page-head bot-head">
                        <span class="avatar big-avatar bot-avatar" inner_html=icon("bot")></span>
                        <div><h1>{b.name.clone()}" "{key_status(b.key.as_ref())}</h1>
                            <small>{format!("Created {}{}", util::full_time(b.created_at), b.created_by.as_ref().map(|n| format!(" by {n}")).unwrap_or_default())}</small></div>
                    </div>
                    {move || d.bot_key.get().filter(|k| k.bot.id == bot_id.get()).map(|k| view! {
                        <KeyReveal issued=k on_done=Callback::new(move |_| d.bot_key.set(None))/>
                    })}
                    <form class="card form-grid bot-form" on:submit=save>
                        <div class="card-head"><h2>"Name and access"</h2></div>
                        <label>"Name"<input required=true maxlength="80" aria-label="Bot name" prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev))/></label>
                        <small class="hint">"Drafts, sent mail and the audit log show this name."</small>
                        <BotAccessEditor all picks scopes/>
                        <div class="dialog-actions">
                            <button class="primary" type="submit" prop:disabled=move || !dirty()>"Save changes"</button>
                            <span class="muted small">{move || if dirty() { "Unsaved changes" } else { "" }}</span>
                        </div>
                    </form>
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
                    <section class="card danger-zone">
                        <h2>"Delete bot"</h2>
                        <p class="hint">"Its key stops working and its own drafts are removed. Mail it sent and the audit log stay."</p>
                        <button class="icon-text danger" on:click=move |_| delete_bot(bot_name.clone())><i inner_html=icon("trash")></i>"Delete bot"</button>
                    </section>
                    <section class="card"><BotApiHelp/></section>
                    <section class="card"><RolesHelp/></section>
                }
            })}
        </div>
    }
}

/// How bots reach PoPosta, next to the roles help, with a prompt to paste
/// into an AI assistant.
#[component]
pub fn BotApiHelp(#[prop(optional)] open: bool) -> impl IntoView {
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
        bot_prompt(&origin.get(), None, "PASTE_THE_BOT_KEY_HERE", "expires on the date shown in PoPosta")
    };
    let step = |n: &'static str, title: &'static str, body: AnyView| {
        view! {
            <li><span class="step-no">{n}</span><div><b>{title}</b><p>{body}</p></div></li>
        }
    };
    view! {
        <details class="help-card" open=open>
            <summary><i inner_html=icon("bot")></i>"How bots and API keys work"</summary>
            <div class="help-content">
                <p class="help-lead">"A bot lets an AI assistant (Claude, ChatGPT…) or a program use PoPosta with a key instead of signing in. Everything it does shows under its name."</p>
                <ol class="help-steps">
                    {step("1", "Create a bot", view! { "Name it after its job. Give it a role in every mailbox or only in some, and admin permissions only if it should help run PoPosta." }.into_any())}
                    {step("2", "Copy the key right away", view! { "It is shown only once, together with a ready prompt. Paste the prompt into your AI assistant: it holds the key and the instructions." }.into_any())}
                    {step("3", "Connect", view! { "AI assistants connect over MCP at "<code>"/mcp"</code>", programs use the JSON API at "<code>"/api/v1"</code>". Both send "<code>"Authorization: Bearer ppb_…"</code>"." }.into_any())}
                    {step("4", "Adjust any time", view! { "Change a bot's access on its page. A new key (with a new expiry) stops the old one at once." }.into_any())}
                </ol>
                <h3 class="help-sub">"Admin permissions"</h3>
                <dl class="scope-grid">
                    {BotScope::ALL.into_iter().map(|sc| view! { <div><dt>{sc.label()}</dt><dd>{sc.help()}</dd></div> }).collect_view()}
                </dl>
                <details class="prompt-sample">
                    <summary>"Example prompt for an AI assistant"</summary>
                    <div class="prompt-head">
                        <span class="hint">"A new key comes with this prompt filled in for its bot."</span>
                        <button class="icon" data-tip="Copy prompt" aria-label="Copy prompt" on:click=move |_| { crate::ui::copy_text(&prompt()); ctx.toast("Prompt copied", None); }>
                            <i inner_html=icon("copy")></i></button>
                    </div>
                    <pre class="ai-prompt">{prompt}</pre>
                </details>
                <p><a class="icon-text" href="/api/docs" rel="external" target="_blank"><i inner_html=icon("external")></i>"API and MCP documentation"</a></p>
            </div>
        </details>
    }
}

//! The mail layout: rail, top bar, keyboard shortcuts, toasts, dialogs and
//! the compose window. Pages render into the Outlet.

use crate::compose::Composer;
use crate::dialogs::Dialogs;
use crate::state::{ctx, label_style, ComposeInit, Dialog};
#[cfg(feature = "hydrate")]
use crate::state::Cmd;
use crate::ui::MailboxMark;
use crate::util::{self, icon};
use leptos::prelude::*;
use leptos_meta::Title;
use leptos_router::components::{Outlet, A};
use leptos_router::hooks::{use_location, use_navigate, use_params_map, use_query_map};
use leptos::task::spawn_local;
use poposta_core::window::Frame;
use poposta_api_types::{ActionResult, Activity, Folder, InboxInfo, MySignatureUpdate, PreferencesUpdate, Role, SignatureSettings};

#[component]
pub fn MailShell() -> impl IntoView {
    let ctx = ctx();
    let params = use_params_map();
    let slug = Memo::new(move |_| params.read().get("inbox").unwrap_or_else(|| "all".into()));
    let current = Memo::new(move |_| ctx.inbox(&slug.get()));
    let menu_open = RwSignal::new(false);
    let pathname = use_location().pathname;
    Effect::new(move |_| {
        let _ = pathname.get();
        menu_open.set(false);
    });

    install_shortcuts(slug);
    // Remember the last mailbox used: it is the default for signature
    // settings in the account menu.
    Effect::new(move |_| {
        let s = slug.get();
        if s != "all" {
            util::set_pref("last-inbox", &s);
        }
    });
    // Pick up saved theme / menu mode (the <html> attributes are already set
    // by the inline script in the page head).
    Effect::new(move |_| {
        if let Some(t) = util::get_pref("theme") {
            ctx.theme.set(t);
        }
        if let Some(n) = util::get_pref("nav") {
            ctx.nav_mode.set(n);
        }
        if let Some(r) = util::get_pref("reading") {
            ctx.reading.set(r);
        }
        if let Some(a) = util::get_pref("after_archive") {
            ctx.after_archive.set(a);
        }
        if util::get_pref("activity").as_deref() == Some("1") {
            ctx.activity_open.set(true);
        }
    });

    let title = move || {
        let me = ctx.me.get();
        let (unread, name) = match (&me, current.get()) {
            (_, Some(i)) => {
                let name = if i.display_name.trim().is_empty() || i.display_name.eq_ignore_ascii_case(&i.address) {
                    i.address.clone()
                } else {
                    format!("{} · {}", i.display_name, i.address)
                };
                (i.counts.inbox_unread, name)
            }
            (Some(m), None) => (m.inboxes.iter().map(|i| i.counts.inbox_unread).sum(), "All inboxes".to_string()),
            _ => (0, "Inbox".to_string()),
        };
        if unread > 0 {
            format!("({unread}) {name} — PoPosta")
        } else {
            format!("{name} — PoPosta")
        }
    };

    view! {
        <Title text=title/>
        <div class="shell" class:menu-open=move || menu_open.get() class:with-activity=move || ctx.activity_open.get()>
            <Sidebar slug current/>
            <Show when=move || menu_open.get()>
                <div class="menu-scrim" on:click=move |_| menu_open.set(false)></div>
            </Show>
            <main>
                <crate::stats::HealthBanner/>
                <Topbar slug current menu_open/>
                <TabBar slug current/>
                <Outlet/>
            </main>
            <Show when=move || ctx.activity_open.get()>
                <crate::activity::ActivityPanel slug current/>
            </Show>
            // Phones: the rail is hidden behind the menu button, so Compose
            // floats over the mail list instead (hidden in a conversation,
            // which has its own Reply buttons, and on Statistics and Server
            // health, which aren't about writing).
            <Show when=move || {
                let p = pathname.get();
                !p.contains("/t/") && !p.ends_with("/stats") && !p.contains("/health") && ctx.compose.with(|c| c.is_none())
            }>
                <ComposeButton current fab=true/>
            </Show>
        </div>
        <Toasts/>
        <Dialogs/>
    }
}

/// Compose in the current mailbox (or the first one you can send from).
#[component]
fn ComposeButton(current: Memo<Option<InboxInfo>>, #[prop(optional)] compact: bool, #[prop(optional)] fab: bool) -> impl IntoView {
    let ctx = ctx();
    // In the address book the main button adds a contact instead.
    let pathname = use_location().pathname;
    let on_contacts = move || pathname.get().ends_with("/contacts");
    let compose = move |_| {
        if on_contacts() {
            ctx.new_contact.update(|n| *n += 1);
            return;
        }
        let me = ctx.me.get_untracked();
        let Some(me) = me else { return };
        let options = crate::sendable(&me);
        let pick = current
            .get_untracked()
            .filter(|c| c.role >= Role::Drafter)
            .or_else(|| options.first().map(|(i, _)| i.clone()));
        match pick {
            Some(inbox) => ctx.compose.set(Some(ComposeInit { inbox_id: inbox.id.clone(), from: inbox.address.clone(), ..Default::default() })),
            None => ctx.toast("You can read these inboxes but not send from them", None),
        }
    };
    view! {
        <button class=if fab { "primary compose-fab" } else if compact { "primary compose compact" } else { "primary compose" } on:click=compose>
            {move || if on_contacts() {
                view! { <i inner_html=icon("plus")></i>"New contact" }.into_any()
            } else {
                view! { <i inner_html=icon("pen")></i>"Compose" }.into_any()
            }}
        </button>
    }
}

/// Inbox, Starred, … with personal counts. Shared by the rail and the tab bar.
#[component]
fn FolderLinks(slug: Memo<String>, current: Memo<Option<InboxInfo>>) -> impl IntoView {
    let ctx = ctx();
    let pathname = use_location().pathname;
    let folder_count = move |f: Folder| -> i64 {
        let counts = |i: &InboxInfo| match f {
            Folder::Inbox => i.counts.inbox_unread,
            Folder::Assigned => i.counts.assigned_to_me,
            Folder::Waiting => i.counts.waiting,
            Folder::Drafts => i.counts.drafts,
            Folder::Spam => i.counts.spam_unread,
            _ => 0,
        };
        match current.get() {
            Some(i) => counts(&i),
            None => ctx.me.with(|m| m.as_ref().map(|m| m.inboxes.iter().map(counts).sum()).unwrap_or(0)),
        }
    };
    let overview = move || (slug.get() == "all").then(|| view! {
        <A href=crate::overview::PATH attr:class=move || if pathname.get() == crate::overview::PATH { "nav-button active" } else { "nav-button" }>
            <i inner_html=icon("overview")></i><span>"Overview"</span>
        </A>
    });
    let folders = Folder::RAIL
        .into_iter()
        .map(|f| {
            let href = move || format!("/i/{}/{}", slug.get(), f.as_str());
            let active = move || {
                let p = pathname.get();
                p == href() || (f == Folder::Inbox && p == format!("/i/{}", slug.get()))
            };
            let glyph = match f {
                Folder::Inbox => "inbox",
                Folder::Starred => "star",
                Folder::Assigned => "assign",
                Folder::Waiting => "clock",
                Folder::Sent => "send",
                Folder::Drafts => "draft",
                Folder::All => "archive",
                Folder::Spam => "spam",
                Folder::Trash => "trash",
            };
            view! {
                <A href=href attr:class=move || if active() { "nav-button active" } else { "nav-button" }>
                    <i inner_html=icon(glyph)></i>
                    <span>{f.label()}</span>
                    {move || {
                        let n = folder_count(f);
                        (n > 0).then(|| view! { <span class="count">{n}</span> })
                    }}
                </A>
            }
        })
        .collect_view();
    view! { {overview}{folders} }
}

#[component]
fn LabelLinks(slug: Memo<String>, current: Memo<Option<InboxInfo>>) -> impl IntoView {
    let ctx = ctx();
    let pathname = use_location().pathname;
    view! {
        <For each=move || current.get().map(|c| c.labels).unwrap_or_default() key=|l| (l.id.clone(), l.name.clone(), l.open, l.open_unread, l.color) let:label>
            {
                let href = format!("/i/{}/label/{}", slug.get_untracked(), label.id);
                let href2 = href.clone();
                let label_id = label.id.clone();
                view! {
                    <A href=href attr:class=move || if pathname.get() == href2 { "nav-button active label-link" } else { "nav-button label-link" } attr:style=label_style(label.color)>
                        <i class="label-icon" inner_html=icon("tag")></i>
                        <span class="label-name">{label.name.clone()}</span>

                        <Show when=move || current.get().map(|c| c.role >= Role::User).unwrap_or(false)>
                            <button class="label-edit" title="Edit or delete label" aria-label="Edit label"
                                on:click={ let label_id = label_id.clone(); move |ev| {
                                    ev.prevent_default();
                                    ev.stop_propagation();
                                    if let Some(c) = current.get_untracked() { ctx.dialog.set(Some(Dialog::EditLabel(c.id, label_id.clone()))); }
                                } }>
                                <i inner_html=icon("pen")></i>
                            </button>
                        </Show>
                        // Conversations still to handle (in the Inbox); bold
                        // when some of them are unread for me.
                        {(label.open > 0).then(|| view! {
                            <span class="count" class:has-unread={label.open_unread > 0}
                                title=format!("{} to handle ({} unread), {} in all", label.open, label.open_unread, label.total)>
                                {label.open}
                            </span>
                        })}
                    </A>
                }
            }
        </For>
    }
}

#[component]
fn Sidebar(slug: Memo<String>, current: Memo<Option<InboxInfo>>) -> impl IntoView {
    let ctx = ctx();
    view! {
        <aside class="sidebar" aria-label="Mailboxes">
            <a class="brand" href="/"><span class="brand-icon" inner_html=util::LOGO></span><span>"PoPosta"</span></a>
            // The mailbox you are in, top left (unmistakable in the All view);
            // click to switch.
            <MailboxSwitcher slug current/>
            <ComposeButton current/>
            <nav><FolderLinks slug current/></nav>
            <Show when=move || current.get().is_some()>
                <div class="label-heading">
                    <span class="section-label">"LABELS"</span>
                    <Show when=move || current.get().map(|c| c.role >= Role::User).unwrap_or(false)>
                        <button class="icon" aria-label="Create label"
                            on:click=move |_| if let Some(c) = current.get_untracked() { ctx.dialog.set(Some(Dialog::NewLabel(c.id))) }>
                            <i inner_html=icon("plus")></i>
                        </button>
                    </Show>
                </div>
                <nav id="labels"><LabelLinks slug current/></nav>
            </Show>
            <nav class="sidebar-foot"><PageLinks slug current/></nav>
        </aside>
    }
}

/// Address book, Templates, Statistics and Server health at the foot of the side menu
/// (top tabs have them in PagesMenu).
#[component]
fn PageLinks(slug: Memo<String>, current: Memo<Option<InboxInfo>>) -> impl IntoView {
    let pathname = use_location().pathname;
    let link = move |page: &'static str, glyph: &'static str, label: &'static str| {
        let href = move || format!("/i/{}/{page}", slug.get());
        view! {
            <A href=href attr:class=move || if pathname.get() == href() { "nav-button active" } else { "nav-button" }>
                <i inner_html=icon(glyph)></i><span>{label}</span>
            </A>
        }
    };
    let health_href = move || format!("/i/{}/health", slug.get());
    view! {
        {link("contacts", "users", "Address book")}
        <Show when=move || current.get().is_some()>
            {link("templates", "page", "Templates")}
            {link("stats", "chart", "Statistics")}
            <A href=health_href attr:class=move || if pathname.get().starts_with(&health_href()) { "nav-button active" } else { "nav-button" }>
                <i inner_html=icon("activity")></i><span>"Server health"</span><crate::health::HealthDot slug/>
            </A>
        </Show>
    }
}

/// The same menu as a horizontal, scrollable tab bar (menu mode "top").
#[component]
fn TabBar(slug: Memo<String>, current: Memo<Option<InboxInfo>>) -> impl IntoView {
    view! {
        <nav class="tabbar" aria-label="Folders and labels">
            <ComposeButton current compact=true/>
            <div class="tabs-scroll">
                <FolderLinks slug current/>
                <Show when=move || current.get().map(|c| !c.labels.is_empty()).unwrap_or(false)>
                    <span class="tab-sep"></span>
                    <LabelLinks slug current/>
                </Show>
            </div>
            <PagesMenu slug current/>
        </nav>
    }
}

/// Top tabs: Address book, Templates, Statistics and Server health behind a ⋮ button
/// at the right end. The button carries the health dot when something
/// needs attention.
#[component]
fn PagesMenu(slug: Memo<String>, current: Memo<Option<InboxInfo>>) -> impl IntoView {
    let open = RwSignal::new(false);
    let pathname = use_location().pathname;
    Effect::new(move |_| {
        let _ = pathname.get();
        open.set(false);
    });
    let on_page = move || {
        let p = pathname.get();
        ["/contacts", "/templates", "/stats", "/health"].iter().any(|s| p.ends_with(s)) || p.ends_with("/health/reports")
    };
    let item = move |page: &'static str, glyph: &'static str, label: &'static str| {
        let href = move || format!("/i/{}/{page}", slug.get());
        view! {
            <A href=href attr:class=move || if pathname.get() == href() { "menu-item active" } else { "menu-item" } attr:role="menuitem">
                <i inner_html=icon(glyph)></i><span>{label}</span>
            </A>
        }
    };
    let health_href = move || format!("/i/{}/health", slug.get());
    view! {
        <div class="pages-menu">
            <button class="icon pages-button" class:active=on_page aria-haspopup="menu" aria-expanded=move || open.get().to_string()
                aria-label="Address book, templates, statistics and server health" title="Address book, templates, statistics and server health"
                on:click=move |_| open.update(|o| *o = !*o)>
                <i inner_html=icon("dots-v")></i>
                <crate::health::HealthDot slug problems_only=true/>
            </button>
            <Show when=move || open.get()>
                <div class="menu-backdrop" on:click=move |_| open.set(false)></div>
                <div class="account-menu pages-list" role="menu" on:keydown=move |ev| if ev.key() == "Escape" { open.set(false) }>
                    {item("contacts", "users", "Address book")}
                    <Show when=move || current.get().is_some()>
                        {item("templates", "page", "Templates")}
                        {item("stats", "chart", "Statistics")}
                        <A href=health_href attr:class=move || if pathname.get() == health_href() { "menu-item active" } else { "menu-item" } attr:role="menuitem">
                            <i inner_html=icon("activity")></i><span>"Server health"</span><crate::health::HealthDot slug/>
                        </A>
                    </Show>
                </div>
            </Show>
        </div>
    }
}

#[component]
fn Topbar(slug: Memo<String>, current: Memo<Option<InboxInfo>>, menu_open: RwSignal<bool>) -> impl IntoView {
    let ctx = ctx();
    let navigate = use_navigate();
    let query = use_query_map();
    let pathname = use_location().pathname;
    let q = RwSignal::new(String::new());
    let on_search = move || pathname.get().ends_with("/search");
    Effect::new(move |_| {
        if on_search() {
            q.set(query.read().get("q").unwrap_or_default());
        } else {
            q.set(String::new());
        }
    });
    let nav_submit = navigate.clone();
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let text = q.get_untracked();
        if text.trim().is_empty() {
            return;
        }
        nav_submit(&format!("/i/{}/search?q={}", slug.get_untracked(), crate::api::enc(text.trim())), Default::default());
    };
    // The detailed search form fills `q` and bumps `go` to run it.
    let advanced = RwSignal::new(false);
    let go = RwSignal::new(0u64);
    {
        let navigate = navigate.clone();
        Effect::new(move |prev: Option<u64>| {
            let n = go.get();
            if prev.is_some_and(|p| p != n) {
                let text = q.get_untracked();
                if !text.trim().is_empty() {
                    navigate(&format!("/i/{}/search?q={}", slug.get_untracked(), crate::api::enc(text.trim())), Default::default());
                }
            }
            n
        });
    }
    // Phones: search is an icon until tapped; then the box covers the bar.
    let search_open = RwSignal::new(false);
    let close_search = {
        let navigate = navigate.clone();
        move |_| {
            search_open.set(false);
            q.set(String::new());
            if on_search() {
                navigate(&format!("/i/{}/inbox", slug.get_untracked()), Default::default());
            }
        }
    };
    // Clear the box; when showing results, also leave the search.
    let clear = move |_| {
        q.set(String::new());
        if on_search() {
            navigate(&format!("/i/{}/inbox", slug.get_untracked()), Default::default());
        }
        util::focus("search");
    };
    view! {
        <header class="topbar" class:searching=move || search_open.get() || on_search()>
            // Phones: the menu button, top left, names the mailbox you are in
            // and opens the menu (with the mailbox list at its top).
            <button class="mobile-menu" aria-label="Menu" aria-expanded=move || menu_open.get().to_string()
                on:click=move |_| menu_open.update(|m| *m = !*m)>
                <i inner_html=icon("menu")></i>
                <span class="mobile-mailbox">{move || current.get().map(|c| c.display_name).unwrap_or_else(|| "All inboxes".into())}</span>
            </button>
            <a class="brand top-brand" href="/"><span class="brand-icon" inner_html=util::LOGO></span><span>"PoPosta"</span></a>
            <div class="top-switch"><MailboxSwitcher slug current compact=true/></div>
            <button class="icon search-toggle" aria-label="Search mail" data-tip="Search"
                on:click=move |_| { search_open.set(true); util::after(30, || util::focus("search")); }>
                <i inner_html=icon("search")></i>
            </button>
            <form class="search" role="search" on:submit=submit>
                <i inner_html=icon("search")></i>
                <input id="search" type="text" autocomplete="off" placeholder="Search mail — from:, has:attachment, label:, is:unread"
                    prop:value=move || q.get() on:input=move |ev| q.set(event_target_value(&ev)) aria-label="Search mail"
                    on:keydown=move |ev| if ev.key() == "Escape" { q.set(String::new()); search_open.set(false); }/>
                <button type="button" class="icon search-close" aria-label="Close search" on:click=close_search>
                    <i inner_html=icon("close")></i>
                </button>
                <Show when=move || !q.get().is_empty() || on_search() fallback=|| view! { <kbd>"/"</kbd> }>
                    <button type="button" class="icon search-clear" title="Clear search" aria-label="Clear search" on:click=clear.clone()>
                        <i inner_html=icon("close")></i>
                    </button>
                </Show>
                <button type="button" class="icon search-advanced" title="Detailed search" aria-label="Detailed search"
                    aria-expanded=move || advanced.get().to_string() on:click=move |_| advanced.update(|a| *a = !*a)>
                    <i inner_html=icon("sliders")></i>
                </button>
            </form>
            <Show when=move || advanced.get()>
                <AdvancedSearch current q open=advanced go/>
            </Show>
            <div class="top-actions">
                <button class="icon activity-toggle" class:on=move || ctx.activity_open.get() aria-label="Mailbox activity"
                    title="Activity: what is happening in this mailbox" aria-pressed=move || ctx.activity_open.get().to_string()
                    on:click=move |_| {
                        let on = !ctx.activity_open.get_untracked();
                        ctx.activity_open.set(on);
                        util::set_pref("activity", if on { "1" } else { "0" });
                    }>
                    <i inner_html=icon("activity")></i>
                </button>
                <OnlineButton/>
                <AccountMenu slug menu_open/>
            </div>
        </header>
    }
}

/// Detailed search: a form for every search option, filled in from the
/// current query; searching writes the query text and runs it.
#[component]
fn AdvancedSearch(current: Memo<Option<InboxInfo>>, q: RwSignal<String>, open: RwSignal<bool>, go: RwSignal<u64>) -> impl IntoView {
    use poposta_core::search::{parse, Location};
    let p = parse(&q.get_untracked());
    let join = |v: &[String]| v.join(" ");
    let from = RwSignal::new(join(&p.from));
    let to = RwSignal::new(join(&p.to));
    let subject = RwSignal::new(join(&p.subject));
    let words = RwSignal::new(p.text.iter().map(|t| if t.contains(' ') { format!("\"{t}\"") } else { t.clone() }).collect::<Vec<_>>().join(" "));
    let without = RwSignal::new(join(&p.not_text));
    let label = RwSignal::new(p.labels.first().cloned().unwrap_or_default());
    let place = RwSignal::new(match p.location {
        Some(Location::Inbox) => "inbox",
        Some(Location::Sent) => "sent",
        Some(Location::Drafts) => "drafts",
        Some(Location::Spam) => "spam",
        Some(Location::Trash) => "trash",
        _ => "",
    }.to_string());
    let attachment = RwSignal::new(p.has_attachment);
    let unread = RwSignal::new(p.unread == Some(true));
    let starred = RwSignal::new(p.starred == Some(true));
    let after = RwSignal::new(p.after.clone().unwrap_or_default());
    let before = RwSignal::new(p.before.clone().unwrap_or_default());
    // op:"value" for each entry (comma or space separated for addresses).
    let quote = |v: &str| if v.contains(' ') { format!("\"{v}\"") } else { v.to_string() };
    let build = move || -> String {
        let mut parts: Vec<String> = Vec::new();
        for (op, sig) in [("from", from), ("to", to)] {
            for a in sig.get_untracked().split([',', ';', ' ']).map(str::trim).filter(|a| !a.is_empty()) {
                parts.push(format!("{op}:{a}"));
            }
        }
        let s = subject.get_untracked();
        if !s.trim().is_empty() {
            parts.push(format!("subject:{}", quote(s.trim())));
        }
        let w = words.get_untracked();
        if !w.trim().is_empty() {
            parts.push(w.trim().to_string());
        }
        for x in without.get_untracked().split_whitespace() {
            parts.push(format!("-{}", x.trim_start_matches('-')));
        }
        let l = label.get_untracked();
        if !l.is_empty() {
            parts.push(format!("label:{}", quote(&l)));
        }
        let pl = place.get_untracked();
        if !pl.is_empty() {
            parts.push(format!("in:{pl}"));
        }
        if attachment.get_untracked() {
            parts.push("has:attachment".into());
        }
        if unread.get_untracked() {
            parts.push("is:unread".into());
        }
        if starred.get_untracked() {
            parts.push("is:starred".into());
        }
        if !after.get_untracked().is_empty() {
            parts.push(format!("after:{}", after.get_untracked()));
        }
        if !before.get_untracked().is_empty() {
            parts.push(format!("before:{}", before.get_untracked()));
        }
        parts.join(" ")
    };
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let text = build();
        if text.trim().is_empty() {
            return;
        }
        q.set(text);
        open.set(false);
        go.update(|n| *n += 1);
    };
    let reset = move |_| {
        for s in [from, to, subject, words, without, label, place, after, before] {
            s.set(String::new());
        }
        attachment.set(false);
        unread.set(false);
        starred.set(false);
    };
    let field = move |label_text: &'static str, sig: RwSignal<String>, ph: &'static str| view! {
        <label><span>{label_text}</span><input type="text" placeholder=ph prop:value=move || sig.get() on:input=move |ev| sig.set(event_target_value(&ev))/></label>
    };
    let labels = move || current.get().map(|c| c.labels).unwrap_or_default();
    view! {
        <div class="menu-backdrop" on:click=move |_| open.set(false)></div>
        <form class="advanced-search" role="search" aria-label="Detailed search" on:submit=submit
            on:keydown=move |ev| if ev.key() == "Escape" { open.set(false) }>
            <div class="adv-grid">
                {field("From", from, "name or address")}
                {field("To", to, "name or address")}
                {field("Subject", subject, "words in the subject")}
                {field("Has the words", words, "anywhere in the mail")}
                {field("Doesn't have", without, "words to leave out")}
                <label><span>"Label"</span>
                    <select on:change=move |ev| label.set(event_target_value(&ev))>
                        <option value="" selected=move || label.get().is_empty()>"Any"</option>
                        {move || labels().into_iter().map(|l| {
                            let (n, n2, n3) = (l.name.clone(), l.name.clone(), l.name.clone());
                            view! { <option value=n selected=move || label.get().eq_ignore_ascii_case(&n2)>{n3}</option> }
                        }).collect_view()}
                    </select>
                </label>
                <label><span>"Search in"</span>
                    <select on:change=move |ev| place.set(event_target_value(&ev))>
                        {[("", "Everywhere but Spam and Trash"), ("inbox", "Inbox"), ("sent", "Sent"), ("drafts", "Drafts"), ("spam", "Spam"), ("trash", "Trash")].into_iter().map(|(v, l)| view! {
                            <option value=v selected=move || place.get() == v>{l}</option>
                        }).collect_view()}
                    </select>
                </label>
                <label><span>"Date"</span>
                    <span class="adv-dates">
                        <input type="date" aria-label="After" prop:value=move || after.get() on:input=move |ev| after.set(event_target_value(&ev))/>
                        <small>"to"</small>
                        <input type="date" aria-label="Before" prop:value=move || before.get() on:input=move |ev| before.set(event_target_value(&ev))/>
                    </span>
                </label>
            </div>
            <div class="adv-checks">
                <label><input type="checkbox" prop:checked=move || attachment.get() on:change=move |ev| attachment.set(event_target_checked(&ev))/>"Has attachment"</label>
                <label><input type="checkbox" prop:checked=move || unread.get() on:change=move |ev| unread.set(event_target_checked(&ev))/>"Unread"</label>
                <label><input type="checkbox" prop:checked=move || starred.get() on:change=move |ev| starred.set(event_target_checked(&ev))/>"Starred"</label>
            </div>
            <div class="adv-actions">
                <button type="button" class="icon-text" on:click=reset>"Clear"</button>
                <button type="button" class="icon-text" on:click=move |_| open.set(false)>"Cancel"</button>
                <button type="submit" class="primary"><i inner_html=icon("search")></i>"Search"</button>
            </div>
        </form>
    }
}

/// The green dot, top right: live updates are connected. Click it to see who
/// else is signed in right now, and what they are doing.
#[component]
fn OnlineButton() -> impl IntoView {
    let ctx = ctx();
    let open = RwSignal::new(false);
    let pathname = use_location().pathname;
    Effect::new(move |_| {
        let _ = pathname.get();
        open.set(false);
    });
    // What someone is doing, from thread presence: "Replying in Sales".
    let doing = move |id: &str| -> String {
        ctx.presence.with(|p| {
            let mut best: Option<(u8, String)> = None;
            for (key, entries) in p {
                let inbox_id = key.split('|').next().unwrap_or("");
                for e in entries.iter().filter(|e| e.person.id == id) {
                    let (rank, what) = match e.activity {
                        Activity::Typing => (3, "Writing a reply"),
                        Activity::Replying => (2, "Replying"),
                        Activity::Viewing => (1, "Reading a conversation"),
                    };
                    if best.as_ref().map(|b| rank > b.0).unwrap_or(true) {
                        let place = ctx.inbox(inbox_id).map(|i| format!(" in {}", i.display_name)).unwrap_or_default();
                        best = Some((rank, format!("{what}{place}")));
                    }
                }
            }
            best.map(|b| b.1).unwrap_or_else(|| "Online".into())
        })
    };
    view! {
        <div class="online-wrap">
            <button class="online" aria-haspopup="dialog" aria-expanded=move || open.get().to_string()
                title=move || if ctx.online.get() { "Live updates connected — who is online?" } else { "Reconnecting…" }
                on:click=move |_| open.update(|o| *o = !*o)>
                <span class="stack">
                    {move || ctx.online_people.get().into_iter().take(4).map(|p| view! {
                        <crate::ui::Avatar person=p.clone()/>
                    }).collect_view()}
                </span>
                <span class="presence" class:offline=move || !ctx.online.get()></span>
                <span class="online-label">{move || {
                    let n = ctx.online_people.with(|p| p.len());
                    if !ctx.online.get() { "Reconnecting…".to_string() } else if n == 0 { "Live".to_string() } else { format!("{n} online") }
                }}</span>
            </button>
            <Show when=move || open.get()>
                <div class="menu-backdrop" on:click=move |_| open.set(false)></div>
                <div class="account-menu online-menu" role="dialog" aria-label="Who is online" on:keydown=move |ev| if ev.key() == "Escape" { open.set(false) }>
                    <div class="menu-section">"Online now"</div>
                    {move || {
                        let people = ctx.online_people.get();
                        if people.is_empty() {
                            view! { <p class="online-empty">{if ctx.online.get() { "Nobody else is online right now." } else { "Reconnecting — the list shows again once live updates are back." }}</p> }.into_any()
                        } else {
                            people.into_iter().map(|p| {
                                let what = doing(&p.id);
                                view! {
                                    <div class="menu-user online-person">
                                        <span class="avatar-wrap"><crate::ui::Avatar person=p.clone()/><span class="presence"></span></span>
                                        <span class="menu-copy"><b>{p.name.clone()}</b><small>{what}</small></span>
                                    </div>
                                }
                            }).collect_view().into_any()
                        }
                    }}
                    <p class="online-note">"People who share a mailbox with you and have PoPosta open."</p>
                </div>
            </Show>
        </div>
    }
}

/// Top-left mailbox box: shows the mailbox you are in and opens the list of
/// mailboxes to switch to. `compact` is the top-bar version (top-tabs menu).
#[component]
fn MailboxSwitcher(slug: Memo<String>, current: Memo<Option<InboxInfo>>, #[prop(optional)] compact: bool) -> impl IntoView {
    let ctx = ctx();
    let open = RwSignal::new(false);
    let pathname = use_location().pathname;
    Effect::new(move |_| {
        let _ = pathname.get();
        open.set(false);
    });
    let is_admin = move || ctx.me.with(|m| m.as_ref().map(|m| m.is_admin).unwrap_or(false));
    // The list is placed under the button with fixed positioning, so the
    // scrolling sidebar does not clip it.
    let pos = RwSignal::new((0.0f64, 0.0f64));
    let toggle = move |_ev: leptos::ev::MouseEvent| {
        #[cfg(feature = "hydrate")]
        {
            use wasm_bindgen::JsCast;
            if let Some(el) = _ev.current_target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) {
                let r = el.get_bounding_client_rect();
                // Keep the list on screen (it is up to 400px wide).
                let vw = web_sys::window().and_then(|w| w.inner_width().ok()).and_then(|v| v.as_f64()).unwrap_or(1024.0);
                let w = 400f64.min(vw - 16.0);
                pos.set((r.left().min(vw - w - 8.0).max(8.0), r.bottom() + 6.0));
            }
        }
        open.update(|o| *o = !*o);
    };
    let menu_style = move || {
        let (x, y) = pos.get();
        format!("position: fixed; left: {x}px; top: {y}px; max-height: calc(100dvh - {y}px - 8px)")
    };
    view! {
        <div class="mbx-switch" class:compact=compact>
            <button class="current-mailbox" class:all-mailboxes=move || current.with(|c| c.is_none())
                aria-haspopup="menu" aria-expanded=move || open.get().to_string() title="Switch mailbox"
                on:click=toggle>
                {move || match current.get() {
                    Some(c) => view! {
                        <MailboxMark mark=c.mark.clone() icon=c.icon.clone()/>
                        <span class="workspace-copy"><b>{c.display_name.clone()}</b><small>{c.address.clone()}</small></span>
                    }.into_any(),
                    None => view! {
                        <span class="workspace-mark">"All"</span>
                        <span class="workspace-copy"><b>"All inboxes"</b><small>{move || {
                            let n = ctx.me.with(|m| m.as_ref().map(|m| m.inboxes.len()).unwrap_or(0));
                            format!("{n} mailbox{} together", if n == 1 { "" } else { "es" })
                        }}</small></span>
                    }.into_any(),
                }}
                <i class="chev" inner_html=icon("chevron")></i>
            </button>
            <Show when=move || open.get()>
                <div class="menu-backdrop" on:click=move |_| open.set(false)></div>
                <div class="account-menu switch-menu" role="menu" style=menu_style on:keydown=move |ev| if ev.key() == "Escape" { open.set(false) }>
                    <div class="menu-section">"Mailboxes"</div>
                    <div class="menu-row" class:current=move || slug.get() == "all">
                        <A href=crate::overview::PATH attr:class="menu-main" on:click=move |_| open.set(false)>
                            <span class="workspace-mark">"All"</span>
                            <span class="menu-copy"><b>"All inboxes"</b><small>"What needs you, and who is on what"</small></span>
                            <span class="mailbox-current">{move || {
                                let n: i64 = ctx.me.with(|m| m.as_ref().map(|m| m.inboxes.iter().map(|i| i.counts.inbox_unread).sum()).unwrap_or(0));
                                (n > 0).then(|| n.to_string())
                            }}</span>
                        </A>
                    </div>
                    {move || ctx.me.get().map(|m| {
                        let admin = m.is_admin;
                        // Grouped by domain, sorted by address; headings only
                        // when there is more than one domain.
                        let domain = |a: &str| a.rsplit_once('@').map(|(_, d)| d.to_lowercase()).unwrap_or_default();
                        let mut inboxes = m.inboxes;
                        inboxes.sort_by_key(|i| (domain(&i.address), i.address.to_lowercase()));
                        let several = inboxes.windows(2).any(|w| domain(&w[0].address) != domain(&w[1].address));
                        let mut last = String::new();
                        inboxes.into_iter().map(|i| {
                            let d = domain(&i.address);
                            let heading = (several && d != last).then(|| view! { <div class="menu-domain">{d.clone()}</div> });
                            last = d;
                            let s1 = i.slug.clone();
                            let s2 = i.address.clone();
                            let icon_src = i.icon.clone();
                            let can_manage = admin || i.role == Role::Manager;
                            view! {
                                {heading}
                                <div class="menu-row" class:current=move || slug.get() == s1>
                                    <A href=format!("/i/{}/inbox", i.slug) attr:class="menu-main" on:click=move |_| open.set(false)>
                                        <MailboxMark mark=i.mark.clone() icon=icon_src/>
                                        <span class="menu-copy"><b>{i.display_name.clone()}</b><small>{format!("{} · {}", i.address, i.role.label())}</small></span>
                                        <span class="mailbox-current">{(i.counts.inbox_unread > 0).then(|| i.counts.inbox_unread.to_string())}</span>
                                    </A>
                                    {can_manage.then(|| {
                                        let s = s2.clone();
                                        view! { <A href=format!("/admin/mailboxes/{s}") attr:class="menu-link" on:click=move |_| open.set(false)>"Manage"</A> }
                                    })}
                                </div>
                            }
                        }).collect_view()
                    })}
                    <Show when=is_admin>
                        <A href="/admin/mailboxes" attr:class="menu-item" on:click=move |_| open.set(false)>
                            <i inner_html=icon("plus")></i>"New mailbox"
                        </A>
                    </Show>
                </div>
            </Show>
        </div>
    }
}

/// Top-right dropdown: admin, the signed-in user, settings, keyboard
/// shortcuts and sign-out. Mailboxes are switched top left.
#[component]
fn AccountMenu(slug: Memo<String>, menu_open: RwSignal<bool>) -> impl IntoView {
    let ctx = ctx();
    let open = RwSignal::new(false);
    let pathname = use_location().pathname;
    Effect::new(move |_| {
        let _ = pathname.get();
        open.set(false);
    });
    let any_manager = move || ctx.me.with(|m| m.as_ref().map(|m| m.is_admin || m.inboxes.iter().any(|i| i.role == Role::Manager)).unwrap_or(false));
    // Drop a picture on your avatar: the editor opens with it.
    let drop_over = RwSignal::new(false);
    let on_drop = move |ev: leptos::ev::DragEvent| {
        ev.prevent_default();
        drop_over.set(false);
        if let Some(url) = crate::avatar::dropped_image(&ev) {
            open.set(false);
            ctx.avatar_drop.set(Some(url));
            ctx.avatar_editor.set(true);
        }
    };
    view! {
        <div class="account">
            // Phones: opening this closes the slide-in menu, so it shows on top.
            <button class="account-button" aria-haspopup="menu" aria-expanded=move || open.get().to_string()
                class:drop-over=move || drop_over.get()
                on:click=move |_| { menu_open.set(false); open.update(|o| *o = !*o) } title="Account and settings — drop a picture here to change yours"
                on:dragover=move |ev| if crate::avatar::dragging_files(&ev) { ev.prevent_default(); drop_over.set(true); }
                on:dragleave=move |_| drop_over.set(false)
                on:drop=on_drop>
                {move || ctx.me.get().map(|m| view! { <crate::ui::Avatar person=m.user.clone()/> })}
                <span class="account-copy">
                    <b>{move || ctx.me.with(|m| m.as_ref().map(|m| m.user.name.clone()).unwrap_or_default())}</b>
                    <small>{move || ctx.me.with(|m| m.as_ref().map(|m| m.user.email.clone()).unwrap_or_default())}</small>
                </span>
                <i class="chev" inner_html=icon("chevron")></i>
            </button>
            <Show when=move || open.get()>
                <div class="menu-backdrop" on:click=move |_| open.set(false)></div>
                <div class="account-menu" role="menu" on:keydown=move |ev| if ev.key() == "Escape" { open.set(false) }>
                    {move || ctx.me.get().map(|m| view! {
                        <div class="menu-user">
                            <button class="avatar-edit" title="Change your picture (shown only inside PoPosta) — or drop one here" aria-label="Change your picture"
                                class:drop-over=move || drop_over.get()
                                on:click=move |_| { open.set(false); ctx.avatar_editor.set(true); }
                                on:dragover=move |ev| if crate::avatar::dragging_files(&ev) { ev.prevent_default(); drop_over.set(true); }
                                on:dragleave=move |_| drop_over.set(false)
                                on:drop=on_drop>
                                <crate::ui::Avatar person=m.user.clone() class="big"/>
                                <span class="avatar-pen"><i inner_html=icon("pen")></i></span>
                            </button>
                            <span class="menu-copy"><b>{m.user.name.clone()}</b><small>{m.user.email.clone()}</small></span>
                        </div>
                    })}
                    <Show when=any_manager>
                        <A href="/admin" attr:class="menu-item" on:click=move |_| open.set(false)>
                            <i inner_html=icon("shield")></i>"Admin"<small>"Mailboxes, users, system settings"</small>
                        </A>
                    </Show>
                    <div class="menu-divider"></div>
                    <SignatureRow slug open/>
                    <StartPageRow/>
                    <div class="menu-prefs">
                        <span>"Theme"</span>
                        <div class="segmented" role="group" aria-label="Theme">
                            {[("system", "monitor", "System"), ("light", "sun", "Light"), ("dark", "moon", "Dark")].into_iter().map(|(v, g, l)| view! {
                                <button class:on=move || ctx.theme.get() == v title=l on:click=move |_| ctx.set_pref("theme", v)>
                                    <i inner_html=icon(g)></i><span>{l}</span>
                                </button>
                            }).collect_view()}
                        </div>
                    </div>
                    <div class="menu-prefs">
                        <span>"Menu"</span>
                        <div class="segmented" role="group" aria-label="Menu layout">
                            {[("side", "sidebar", "Side"), ("top", "tabs", "Top tabs")].into_iter().map(|(v, g, l)| view! {
                                <button class:on=move || ctx.nav_mode.get() == v title=l on:click=move |_| ctx.set_pref("nav", v)>
                                    <i inner_html=icon(g)></i><span>{l}</span>
                                </button>
                            }).collect_view()}
                        </div>
                    </div>
                    <div class="menu-prefs">
                        <span>"Reading"</span>
                        <div class="segmented" role="group" aria-label="Reading layout">
                            {[("page", "page", "Full page"), ("pane", "split", "Side pane")].into_iter().map(|(v, g, l)| view! {
                                <button class:on=move || ctx.reading.get() == v
                                    title=if v == "pane" { "Mail list on the left, the open conversation on the right" } else { "A conversation opens in place of the list" }
                                    on:click=move |_| ctx.set_pref("reading", v)>
                                    <i inner_html=icon(g)></i><span>{l}</span>
                                </button>
                            }).collect_view()}
                        </div>
                    </div>
                    <div class="menu-prefs">
                        <span class="pref-label">"After archiving"<small>"also trash, spam, send & archive"</small></span>
                        <div class="segmented" role="group" aria-label="After archiving">
                            {[("next", "chevron", "Next"), ("list", "list", "Back to list")].into_iter().map(|(v, g, l)| view! {
                                <button class:on=move || ctx.after_archive.get() == v
                                    title=if v == "next" { "Open the next conversation" } else { "Go back to the list you came from" }
                                    on:click=move |_| ctx.set_pref("after_archive", v)>
                                    <i inner_html=icon(g)></i><span>{l}</span>
                                </button>
                            }).collect_view()}
                        </div>
                    </div>
                    <button class="menu-item" on:click=move |_| { open.set(false); ctx.dialog.set(Some(Dialog::Notifications)); }>
                        <i inner_html=icon("bell")></i>"Notifications"<small>"New mail on your phone or computer"</small>
                    </button>
                    <button class="menu-item" on:click=move |_| { open.set(false); ctx.dialog.set(Some(Dialog::Shortcuts)); }>
                        <i inner_html=icon("keyboard")></i>"Keyboard shortcuts"<kbd>"?"</kbd>
                    </button>
                    // A form, not a link: sign-out is a POST so other sites can't trigger it.
                    <form method="post" action="/auth/logout">
                        <button type="submit" class="menu-item"><i inner_html=icon("logout")></i>"Sign out"</button>
                    </form>
                </div>
            </Show>
        </div>
    }
}

/// Signature for the current (or last used) mailbox: the mailbox's own, or
/// the user's custom one. Hovering an option shows the signature itself.
#[component]
fn SignatureRow(slug: Memo<String>, open: RwSignal<bool>) -> impl IntoView {
    let ctx = ctx();
    let inbox = Memo::new(move |_| {
        let s = slug.get();
        let s = if s == "all" { util::get_pref("last-inbox").unwrap_or_default() } else { s };
        ctx.inbox(&s).or_else(|| ctx.me.with(|m| m.as_ref().and_then(|m| m.inboxes.first().cloned())))
    });
    let settings = RwSignal::new(None::<SignatureSettings>);
    Effect::new(move |_| {
        let Some(i) = inbox.get() else { return };
        spawn_local(async move {
            if let Ok(s) = crate::api::get::<SignatureSettings>(&format!("/inboxes/{}/signature", crate::api::enc(&i.id))).await {
                settings.set(Some(s));
            }
        });
    });
    let render = move |template: String| -> String {
        match (ctx.me.get(), inbox.get()) {
            (Some(me), Some(i)) if !template.trim().is_empty() => crate::dialogs::preview(&template, &i, &me),
            _ => "(empty)".into(),
        }
    };
    let choose = move |custom: bool| {
        let Some(i) = inbox.get_untracked() else { return };
        let has_custom = settings.with_untracked(|s| s.as_ref().map(|s| !s.custom.trim().is_empty()).unwrap_or(false));
        if custom && !has_custom {
            open.set(false);
            ctx.dialog.set(Some(Dialog::Signature(i.id)));
            return;
        }
        settings.update(|s| if let Some(s) = s { s.use_custom = custom });
        spawn_local(async move {
            let req = MySignatureUpdate { use_custom: custom, custom: None };
            match crate::api::put::<_, ActionResult>(&format!("/inboxes/{}/signature/mine", crate::api::enc(&i.id)), &req).await {
                Ok(r) => ctx.toast(r.message, None),
                Err(e) => ctx.error(&e),
            }
        });
    };
    view! {
        <Show when=move || inbox.with(|i| i.as_ref().map(|i| i.role >= Role::Drafter).unwrap_or(false))>
            <div class="menu-prefs">
                <span class="pref-label">"Signature"<small>{move || inbox.get().map(|i| i.display_name).unwrap_or_default()}</small></span>
                <div class="segmented" role="group" aria-label="Signature">
                    <button class:on=move || settings.with(|s| s.as_ref().map(|s| !s.use_custom).unwrap_or(true))
                        data-tip=move || render(settings.with(|s| s.as_ref().map(|s| s.mailbox.clone()).unwrap_or_default()))
                        on:click=move |_| choose(false)>"Default"</button>
                    <button class:on=move || settings.with(|s| s.as_ref().map(|s| s.use_custom).unwrap_or(false))
                        data-tip=move || settings.with(|s| match s {
                            Some(s) if !s.custom.trim().is_empty() => None,
                            _ => Some("No custom signature yet — click to write one".to_string()),
                        }).unwrap_or_else(|| render(settings.with(|s| s.as_ref().map(|s| s.custom.clone()).unwrap_or_default())))
                        on:click=move |_| choose(true)>"Custom"</button>
                    <button data-tip="Edit your custom signature" aria-label="Edit custom signature"
                        on:click=move |_| if let Some(i) = inbox.get_untracked() { open.set(false); ctx.dialog.set(Some(Dialog::Signature(i.id))); }>
                        <i inner_html=icon("pen")></i>
                    </button>
                </div>
            </div>
        </Show>
    }
}

/// Personal start page after sign-in: any folder or label of any mailbox.
#[component]
fn StartPageRow() -> impl IntoView {
    let ctx = ctx();
    let set = move |path: String| {
        let req = PreferencesUpdate { start_path: if path.is_empty() { None } else { Some(path) } };
        spawn_local(async move {
            match crate::api::put::<_, ActionResult>("/me/preferences", &req).await {
                Ok(r) => {
                    ctx.toast(r.message, None);
                    ctx.refresh_me();
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    view! {
        <div class="menu-prefs">
            <span class="pref-label">"Start page"<small>"after signing in"</small></span>
            <select class="pref-select" on:change=move |ev| set(event_target_value(&ev))>
                {move || ctx.me.get().map(|m| {
                    let current = m.start_path.clone().unwrap_or_default();
                    let opt = |value: String, label: String| {
                        let sel = value == current;
                        view! { <option value=value selected=sel>{label}</option> }
                    };
                    view! {
                        {opt(String::new(), "Last used mailbox".into())}
                        <optgroup label="All inboxes">
                            {opt(crate::overview::PATH.into(), "All inboxes · Overview".into())}
                            {Folder::RAIL.iter().filter(|f| **f != Folder::Drafts).map(|f| opt(format!("/i/all/{}", f.as_str()), format!("All inboxes · {}", f.label()))).collect_view()}
                        </optgroup>
                        {m.inboxes.iter().map(|i| view! {
                            <optgroup label=i.display_name.clone()>
                                {Folder::RAIL.iter().map(|f| opt(format!("/i/{}/{}", i.slug, f.as_str()), format!("{} · {}", i.display_name, f.label()))).collect_view()}
                                {i.labels.iter().map(|l| opt(format!("/i/{}/label/{}", i.slug, l.id), format!("{} · {}", i.display_name, l.name))).collect_view()}
                            </optgroup>
                        }).collect_view()}
                    }
                })}
            </select>
        </div>
    }
}

/// The New message window. Mounted once at the app root (not in a page
/// layout), so moving between mail and admin pages keeps it open with
/// whatever you were writing.
#[component]
pub fn ComposeModal() -> impl IntoView {
    let ctx = ctx();
    // Where the window was dragged to; None = its usual place, bottom right.
    // It is remembered in this browser and only fitted to the browser window
    // when shown, so making that smaller for a moment doesn't lose it.
    let frame = RwSignal::new(None::<Frame>);
    let viewport = RwSignal::new((0.0, 0.0));
    Effect::new(move |_| {
        viewport.set(util::viewport());
        frame.set(util::get_pref("compose_window").and_then(|p| Frame::from_pref(&p)));
    });
    let resized = window_event_listener(leptos::ev::resize, move |_| viewport.set(util::viewport()));
    on_cleanup(move || resized.remove());

    // What the pointer holds: ("" = the title bar, else the edge, pointer
    // position and frame at the start).
    let grab = StoredValue::new(None::<(String, f64, f64, Frame)>);
    // The last press was on the title bar (for the double-click).
    let on_title = StoredValue::new(false);
    let window = NodeRef::<leptos::html::Div>::new();
    let press = move |ev: leptos::ev::PointerEvent| {
        on_title.set_value(false);
        if ev.button() != 0 {
            return;
        }
        let (Some(edge), Some(el)) = (util::window_grip(&ev), window.get_untracked()) else { return };
        on_title.set_value(edge.is_empty());
        let start = util::frame_of(&el);
        grab.set_value(Some((edge, ev.client_x() as f64, ev.client_y() as f64, start)));
        // Keeps the drag going outside the window and over message frames.
        let _ = el.set_pointer_capture(ev.pointer_id());
    };
    let drag = move |ev: leptos::ev::PointerEvent| {
        let Some((edge, x, y, start)) = grab.get_value() else { return };
        let (dx, dy) = (ev.client_x() as f64 - x, ev.client_y() as f64 - y);
        // A click that trembles is not a drag.
        if frame.get_untracked().is_none() && dx.abs() + dy.abs() < 4.0 {
            return;
        }
        let view = viewport.get_untracked();
        frame.set(Some(if edge.is_empty() { start.moved(dx, dy, view) } else { start.resized(&edge, dx, dy, view) }));
    };
    let release = move |_: leptos::ev::PointerEvent| {
        if grab.get_value().is_some() {
            grab.set_value(None);
            if let Some(f) = frame.get_untracked() {
                util::set_pref("compose_window", &f.to_pref());
            }
        }
    };
    let reset = move |_| {
        if on_title.get_value() {
            frame.set(None);
            util::set_pref("compose_window", "");
        }
    };
    // Custom properties, so the phone layout can ignore them.
    let style = move || {
        frame.get().map(|f| {
            let f = f.fitted(viewport.get());
            format!("--cw-x:{}px;--cw-y:{}px;--cw-w:{}px;--cw-h:{}px", f.x, f.y, f.w, f.h)
        }).unwrap_or_default()
    };
    view! {
        {move || ctx.compose.get().map(|init| view! {
            <div class="compose-window" class:placed=move || frame.with(|f| f.is_some()) style=style node_ref=window role="dialog" aria-label="New message"
                on:pointerdown=press on:pointermove=drag on:pointerup=release on:pointercancel=release on:dblclick=reset
                // Dragging must not take the caret out of the text.
                on:mousedown=move |ev| if grab.with_value(|g| g.is_some()) { ev.prevent_default(); }>
                {["n", "e", "s", "w", "ne", "nw", "se", "sw"].map(|e| view! { <div class=format!("grip {e}") data-edge=e aria-hidden="true"></div> }).collect_view()}
                // Starts full screen; the shrink button (or Esc) makes it a window.
                <Composer init=init.clone() start_full=true on_close=Callback::new(move |_| ctx.compose.set(None))/>
            </div>
        })}
    }
}

#[component]
fn Toasts() -> impl IntoView {
    let ctx = ctx();
    view! {
        <div class="toasts" role="status" aria-live="polite">
            <For each=move || ctx.toasts.get() key=|t| t.id let:t>
                <div class="toast">
                    <span>{t.text.clone()}</span>
                    {t.undo.clone().map(|u| {
                        let id = t.id;
                        view! { <button class="toast-undo" on:click=move |_| ctx.run_undo(u.clone(), id)>"Undo"</button> }
                    })}
                </div>
            </For>
        </div>
    }
}

/// j/k, o, e, r, shift+r, f, c, /, shift+i, shift+u, s, #, x, ?
fn install_shortcuts(slug: Memo<String>) {
    #[cfg(feature = "hydrate")]
    {
        let ctx = ctx();
        Effect::new(move |installed: Option<bool>| {
            if installed.is_some() {
                return true;
            }
            let handle = window_event_listener(leptos::ev::keydown, move |ev| {
                if ev.meta_key() || ev.ctrl_key() || ev.alt_key() {
                    return;
                }
                if ctx.dialog.get_untracked().is_some() || ctx.compose.get_untracked().is_some() {
                    if ev.key() == "Escape" {
                        ctx.dialog.set(None);
                    }
                    return;
                }
                if util::typing_in_field() {
                    return;
                }
                let cmd = match ev.key().as_str() {
                    "j" => Some(Cmd::Next),
                    "k" => Some(Cmd::Prev),
                    "o" | "Enter" => Some(Cmd::Open),
                    "u" | "Escape" => Some(Cmd::Back),
                    "e" => Some(Cmd::Archive),
                    "r" => Some(Cmd::ReplyAll),
                    "R" => Some(Cmd::ReplySender),
                    "f" => Some(Cmd::Forward),
                    "I" => Some(Cmd::MarkRead),
                    "U" => Some(Cmd::MarkUnread),
                    "s" => Some(Cmd::Star),
                    "#" => Some(Cmd::Trash),
                    "x" => Some(Cmd::Select),
                    "/" => {
                        ev.prevent_default();
                        util::focus("search");
                        None
                    }
                    "?" => {
                        ctx.dialog.set(Some(Dialog::Shortcuts));
                        None
                    }
                    "c" => {
                        ev.prevent_default();
                        if let Some(me) = ctx.me.get_untracked() {
                            let options = crate::sendable(&me);
                            let here = ctx.inbox(&slug.get_untracked()).filter(|i| i.role >= Role::Drafter);
                            if let Some(i) = here.or_else(|| options.first().map(|o| o.0.clone())) {
                                ctx.compose.set(Some(ComposeInit { inbox_id: i.id.clone(), from: i.address.clone(), ..Default::default() }));
                            }
                        }
                        None
                    }
                    _ => None,
                };
                if let Some(c) = cmd {
                    ev.prevent_default();
                    ctx.dispatch(c);
                }
            });
            std::mem::forget(handle);
            true
        });
    }
    #[cfg(not(feature = "hydrate"))]
    let _ = slug;
}

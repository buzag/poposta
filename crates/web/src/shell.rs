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
use poposta_api_types::{Folder, InboxInfo, Role};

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
    // Pick up saved theme / menu mode (the <html> attributes are already set
    // by the inline script in the page head).
    Effect::new(move |_| {
        if let Some(t) = util::get_pref("theme") {
            ctx.theme.set(t);
        }
        if let Some(n) = util::get_pref("nav") {
            ctx.nav_mode.set(n);
        }
    });

    let title = move || {
        let me = ctx.me.get();
        let (unread, name) = match (&me, current.get()) {
            (_, Some(i)) => (i.counts.inbox_unread, format!("{}@", i.slug)),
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
        <div class="shell" class:menu-open=move || menu_open.get()>
            <Sidebar slug current/>
            <main>
                <Topbar slug current menu_open/>
                <TabBar slug current/>
                <Outlet/>
            </main>
        </div>
        <ComposeModal/>
        <Toasts/>
        <Dialogs/>
    }
}

/// Compose in the current mailbox (or the first one you can send from).
#[component]
fn ComposeButton(current: Memo<Option<InboxInfo>>, #[prop(optional)] compact: bool) -> impl IntoView {
    let ctx = ctx();
    let compose = move |_| {
        let me = ctx.me.get_untracked();
        let Some(me) = me else { return };
        let options = crate::sendable(&me);
        let pick = current
            .get_untracked()
            .filter(|c| c.role >= Role::Agent)
            .or_else(|| options.first().map(|(i, _)| i.clone()));
        match pick {
            Some(inbox) => ctx.compose.set(Some(ComposeInit { inbox_id: inbox.id.clone(), from: inbox.address.clone(), ..Default::default() })),
            None => ctx.toast("You can read these inboxes but not send from them", None),
        }
    };
    view! {
        <button class=if compact { "primary compose compact" } else { "primary compose" } on:click=compose>
            <i inner_html=icon("pen")></i>"Compose"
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
            Folder::Drafts => i.counts.drafts,
            Folder::Spam => i.counts.spam_unread,
            _ => 0,
        };
        match current.get() {
            Some(i) => counts(&i),
            None => ctx.me.with(|m| m.as_ref().map(|m| m.inboxes.iter().map(counts).sum()).unwrap_or(0)),
        }
    };
    Folder::RAIL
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
        .collect_view()
}

#[component]
fn LabelLinks(slug: Memo<String>, current: Memo<Option<InboxInfo>>) -> impl IntoView {
    let pathname = use_location().pathname;
    view! {
        <For each=move || current.get().map(|c| c.labels).unwrap_or_default() key=|l| (l.id.clone(), l.name.clone(), l.unread, l.color) let:label>
            {
                let href = format!("/i/{}/label/{}", slug.get_untracked(), label.id);
                let href2 = href.clone();
                view! {
                    <A href=href attr:class=move || if pathname.get() == href2 { "nav-button active" } else { "nav-button" } attr:style=label_style(label.color)>
                        <i class="label-icon" inner_html=icon("tag")></i>
                        <span class="label-name">{label.name.clone()}</span>
                        {(label.unread > 0).then(|| view! { <span class="count">{label.unread}</span> })}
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
            <div class="brand"><span class="brand-icon" inner_html=util::LOGO></span><span>"PoPosta"</span></div>
            <ComposeButton current/>
            <nav><FolderLinks slug current/></nav>
            <Show when=move || current.get().is_some()>
                <div class="label-heading">
                    <span class="section-label">"LABELS"</span>
                    <Show when=move || current.get().map(|c| c.role >= Role::Agent).unwrap_or(false)>
                        <button class="icon" aria-label="Create label"
                            on:click=move |_| if let Some(c) = current.get_untracked() { ctx.dialog.set(Some(Dialog::NewLabel(c.id))) }>
                            <i inner_html=icon("plus")></i>
                        </button>
                    </Show>
                </div>
                <nav id="labels"><LabelLinks slug current/></nav>
            </Show>
        </aside>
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
        </nav>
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
    // Clear the box; when showing results, also leave the search.
    let clear = move |_| {
        q.set(String::new());
        if on_search() {
            navigate(&format!("/i/{}/inbox", slug.get_untracked()), Default::default());
        }
        util::focus("search");
    };
    // People active anywhere in the current inbox (from live presence).
    let active_people = move || {
        let inbox_id = current.get().map(|c| c.id);
        ctx.presence.with(|p| {
            let mut people: Vec<poposta_api_types::Person> = Vec::new();
            for (k, entries) in p {
                if inbox_id.as_ref().map(|id| k.starts_with(&format!("{id}|"))).unwrap_or(true) {
                    for e in entries {
                        if !people.iter().any(|x| x.id == e.person.id) {
                            people.push(e.person.clone());
                        }
                    }
                }
            }
            people
        })
    };
    view! {
        <header class="topbar">
            <div class="brand top-brand"><span class="brand-icon" inner_html=util::LOGO></span><span>"PoPosta"</span></div>
            <button class="icon mobile-menu" aria-label="Menu" on:click=move |_| menu_open.update(|m| *m = !*m)><i inner_html=icon("menu")></i></button>
            <form class="search" role="search" on:submit=submit>
                <i inner_html=icon("search")></i>
                <input id="search" type="text" autocomplete="off" placeholder="Search mail — from:, has:attachment, label:, is:unread"
                    prop:value=move || q.get() on:input=move |ev| q.set(event_target_value(&ev)) aria-label="Search mail"
                    on:keydown=move |ev| if ev.key() == "Escape" { q.set(String::new()); }/>
                <Show when=move || !q.get().is_empty() || on_search() fallback=|| view! { <kbd>"/"</kbd> }>
                    <button type="button" class="icon search-clear" title="Clear search" aria-label="Clear search" on:click=clear.clone()>
                        <i inner_html=icon("close")></i>
                    </button>
                </Show>
            </form>
            <div class="top-actions">
                <span class="online" title=move || if ctx.online.get() { "Live updates connected" } else { "Reconnecting…" }>
                    <span class="stack">
                        {move || active_people().into_iter().take(4).map(|p| view! {
                            <span class=format!("avatar av-{}", p.color) title=p.name.clone()>{p.initials.clone()}</span>
                        }).collect_view()}
                    </span>
                    <span class="presence" class:offline=move || !ctx.online.get()></span>
                    {move || {
                        let n = active_people().len();
                        if !ctx.online.get() { "Reconnecting…".to_string() } else if n == 0 { "Live".to_string() } else { format!("{n} active") }
                    }}
                </span>
                <AccountMenu slug current/>
            </div>
        </header>
    }
}

/// Top-right dropdown: mailbox switcher, admin, the signed-in user, settings,
/// keyboard shortcuts and sign-out.
#[component]
fn AccountMenu(slug: Memo<String>, current: Memo<Option<InboxInfo>>) -> impl IntoView {
    let ctx = ctx();
    let open = RwSignal::new(false);
    let pathname = use_location().pathname;
    Effect::new(move |_| {
        let _ = pathname.get();
        open.set(false);
    });
    let is_admin = move || ctx.me.with(|m| m.as_ref().map(|m| m.is_admin).unwrap_or(false));
    let any_manager = move || ctx.me.with(|m| m.as_ref().map(|m| m.is_admin || m.inboxes.iter().any(|i| i.role == Role::Manager)).unwrap_or(false));
    view! {
        <div class="account">
            <button class="account-button" aria-haspopup="menu" aria-expanded=move || open.get().to_string()
                on:click=move |_| open.update(|o| *o = !*o) title="Switch mailbox and account">
                {move || match current.get() {
                    Some(c) => view! { <MailboxMark mark=c.mark icon=c.icon/> }.into_any(),
                    None => view! { <span class="workspace-mark">"All"</span> }.into_any(),
                }}
                <span class="account-copy">
                    <b>{move || current.get().map(|c| c.display_name).unwrap_or_else(|| "All inboxes".into())}</b>
                    <small>{move || ctx.me.with(|m| m.as_ref().map(|m| m.user.name.clone()).unwrap_or_default())}</small>
                </span>
                <i class="chev" inner_html=icon("chevron")></i>
            </button>
            <Show when=move || open.get()>
                <div class="menu-backdrop" on:click=move |_| open.set(false)></div>
                <div class="account-menu" role="menu" on:keydown=move |ev| if ev.key() == "Escape" { open.set(false) }>
                    <div class="menu-section">"Mailboxes"</div>
                    <div class="menu-row" class:current=move || slug.get() == "all">
                        <A href="/i/all/inbox" attr:class="menu-main" on:click=move |_| open.set(false)>
                            <span class="workspace-mark">"All"</span>
                            <span class="menu-copy"><b>"All inboxes"</b><small>"Everything you have access to"</small></span>
                            <span class="mailbox-current">{move || {
                                let n: i64 = ctx.me.with(|m| m.as_ref().map(|m| m.inboxes.iter().map(|i| i.counts.inbox_unread).sum()).unwrap_or(0));
                                (n > 0).then(|| n.to_string())
                            }}</span>
                        </A>
                    </div>
                    {move || ctx.me.get().map(|m| {
                        let admin = m.is_admin;
                        m.inboxes.into_iter().map(|i| {
                            let s1 = i.slug.clone();
                            let s2 = i.slug.clone();
                            let icon_src = i.icon.clone();
                            let can_manage = admin || i.role == Role::Manager;
                            view! {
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
                        <A href="/admin/mailboxes/new" attr:class="menu-item" on:click=move |_| open.set(false)>
                            <i inner_html=icon("plus")></i>"New mailbox"
                        </A>
                    </Show>
                    <Show when=any_manager>
                        <A href="/admin" attr:class="menu-item" on:click=move |_| open.set(false)>
                            <i inner_html=icon("shield")></i>"Admin"<small>"Mailboxes, users, system settings"</small>
                        </A>
                    </Show>
                    <div class="menu-divider"></div>
                    {move || ctx.me.get().map(|m| view! {
                        <div class="menu-user">
                            <span class=format!("avatar av-{}", m.user.color)>{m.user.initials.clone()}</span>
                            <span class="menu-copy"><b>{m.user.name.clone()}</b><small>{m.user.email.clone()}</small></span>
                        </div>
                    })}
                    <button class="menu-item" on:click=move |_| { open.set(false); ctx.dialog.set(Some(Dialog::Settings(current.get_untracked().map(|c| c.id)))); }>
                        <i inner_html=icon("settings")></i>"Settings"
                    </button>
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
                    <button class="menu-item" on:click=move |_| { open.set(false); ctx.dialog.set(Some(Dialog::Shortcuts)); }>
                        <i inner_html=icon("keyboard")></i>"Keyboard shortcuts"<kbd>"?"</kbd>
                    </button>
                    <a class="menu-item" href="/auth/logout" rel="external"><i inner_html=icon("logout")></i>"Sign out"</a>
                </div>
            </Show>
        </div>
    }
}

#[component]
fn ComposeModal() -> impl IntoView {
    let ctx = ctx();
    view! {
        {move || ctx.compose.get().map(|init| view! {
            <div class="compose-window" role="dialog" aria-label="New message">
                <Composer init=init.clone() on_close=Callback::new(move |_| ctx.compose.set(None))/>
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
                            let here = ctx.inbox(&slug.get_untracked()).filter(|i| i.role >= Role::Agent);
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

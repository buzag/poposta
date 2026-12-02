//! The mail layout: rail, top bar, keyboard shortcuts, toasts, dialogs and
//! the compose window. Pages render into the Outlet.

use crate::compose::Composer;
use crate::dialogs::Dialogs;
use crate::state::{ctx, label_style, ComposeInit, Dialog};
#[cfg(feature = "hydrate")]
use crate::state::Cmd;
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
                <Outlet/>
            </main>
        </div>
        <ComposeModal/>
        <Toasts/>
        <Dialogs/>
    }
}

#[component]
fn Sidebar(slug: Memo<String>, current: Memo<Option<InboxInfo>>) -> impl IntoView {
    let ctx = ctx();
    let pathname = use_location().pathname;
    let path = move || pathname.get();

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

    let is_manager = move || {
        ctx.me.with(|m| m.as_ref().map(|m| m.is_admin || m.inboxes.iter().any(|i| i.role == Role::Manager)).unwrap_or(false))
    };

    view! {
        <aside class="sidebar" aria-label="Mailboxes">
            <div class="brand"><span class="brand-icon" inner_html=util::LOGO></span><span>"PoPosta"</span></div>
            <button class="workspace" on:click=move |_| ctx.dialog.set(Some(Dialog::Switcher)) aria-label="Switch inbox">
                <span class="workspace-mark">{move || current.get().map(|c| c.mark).unwrap_or_else(|| "All".into())}</span>
                <span class="workspace-copy">
                    <b>{move || current.get().map(|c| c.display_name).unwrap_or_else(|| "All inboxes".into())}</b>
                    <small>{move || current.get().map(|c| c.address).unwrap_or_else(|| {
                        let n = ctx.me.with(|m| m.as_ref().map(|m| m.inboxes.len()).unwrap_or(0));
                        format!("{n} inboxes")
                    })}</small>
                </span>
                <i inner_html=icon("switch")></i>
            </button>
            <button class="primary compose" on:click=compose><i inner_html=icon("pen")></i>"Compose"</button>
            <nav>
                {Folder::RAIL.into_iter().map(|f| {
                    let href = move || format!("/i/{}/{}", slug.get(), f.as_str());
                    let active = move || {
                        let p = path();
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
                }).collect_view()}
            </nav>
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
                <nav id="labels">
                    <For each=move || current.get().map(|c| c.labels).unwrap_or_default() key=|l| (l.id.clone(), l.name.clone(), l.unread, l.color) let:label>
                        {
                            let href = format!("/i/{}/label/{}", slug.get_untracked(), label.id);
                            let href2 = href.clone();
                            view! {
                                <A href=href attr:class=move || if path() == href2 { "nav-button active" } else { "nav-button" } attr:style=label_style(label.color)>
                                    <i class="label-icon" inner_html=icon("tag")></i>
                                    <span class="label-name">{label.name.clone()}</span>
                                    {(label.unread > 0).then(|| view! { <span class="count">{label.unread}</span> })}
                                </A>
                            }
                        }
                    </For>
                </nav>
            </Show>
            <div class="sidebar-bottom">
                <Show when=is_manager>
                    <a class="nav-button" href="/admin"><i inner_html=icon("shield")></i><span>"Admin"</span></a>
                </Show>
                <button class="nav-button" on:click=move |_| ctx.dialog.set(Some(Dialog::Shortcuts))>
                    <i inner_html=icon("keyboard")></i><span>"Keyboard shortcuts"</span>
                </button>
                <div class="profile">
                    {move || ctx.me.get().map(|m| view! {
                        <span class=format!("avatar av-{}", m.user.color)>{m.user.initials.clone()}</span>
                        <span class="profile-copy"><b>{m.user.name.clone()}</b><small>{m.user.email.clone()}</small></span>
                    })}
                    <a class="icon" href="/auth/logout" rel="external" title="Sign out" aria-label="Sign out"><i inner_html=icon("logout")></i></a>
                </div>
            </div>
        </aside>
    }
}

#[component]
fn Topbar(slug: Memo<String>, current: Memo<Option<InboxInfo>>, menu_open: RwSignal<bool>) -> impl IntoView {
    let ctx = ctx();
    let navigate = use_navigate();
    let query = use_query_map();
    let pathname = use_location().pathname;
    let q = RwSignal::new(String::new());
    Effect::new(move |_| {
        if pathname.get().ends_with("/search") {
            q.set(query.read().get("q").unwrap_or_default());
        } else {
            q.set(String::new());
        }
    });
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let text = q.get_untracked();
        if text.trim().is_empty() {
            return;
        }
        navigate(&format!("/i/{}/search?q={}", slug.get_untracked(), crate::api::enc(text.trim())), Default::default());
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
            <button class="icon mobile-menu" aria-label="Menu" on:click=move |_| menu_open.update(|m| *m = !*m)><i inner_html=icon("menu")></i></button>
            <form class="search" role="search" on:submit=submit>
                <i inner_html=icon("search")></i>
                <input id="search" type="search" placeholder="Search mail — from:, has:attachment, label:, is:unread"
                    prop:value=move || q.get() on:input=move |ev| q.set(event_target_value(&ev)) aria-label="Search mail"/>
                <kbd>"/"</kbd>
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
                <Show when=move || current.get().is_some()>
                    <button class="icon" title="Inbox settings" aria-label="Inbox settings"
                        on:click=move |_| if let Some(c) = current.get_untracked() { ctx.dialog.set(Some(Dialog::Settings(c.id))) }>
                        <i inner_html=icon("settings")></i>
                    </button>
                </Show>
            </div>
        </header>
    }
}

#[component]
fn ComposeModal() -> impl IntoView {
    let ctx = ctx();
    view! {
        {move || ctx.compose.get().map(|init| view! {
            <div class="compose-window" role="dialog" aria-label="New message">
                <header class="dialog-head">
                    <h2>{if init.draft_id.is_some() { "Draft" } else { "New message" }}</h2>
                    <button class="icon" aria-label="Close" on:click=move |_| ctx.compose.set(None)><i inner_html=icon("close")></i></button>
                </header>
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

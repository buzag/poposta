//! PoPosta web client (Leptos). Server-rendered shell, then hydrated as WASM.
//! Mail data loads from /api/v1 after hydration and stays live over a WebSocket.
// Browser-only helpers are unused when compiled for server rendering.
#![cfg_attr(not(feature = "hydrate"), allow(dead_code))]
// Release builds of the large view trees need more than the default 128.
#![recursion_limit = "256"]

mod activity;
mod admin;
mod avatar;
mod backup;
mod api;
mod compose;
mod contacts;
mod dialogs;
mod health;
mod live;
mod mailbox;
mod retention;
mod notify;
mod overview;
mod shell;
mod state;
mod stats;
mod templates;
mod thread;
mod ui;
mod util;
mod workhours;

use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_meta::*;
use leptos_router::components::{ParentRoute, Route, Router, Routes};
use leptos_router::hooks::{use_navigate, use_query_map};
use leptos_router::path;
use poposta_api_types::{Me, Role};
use state::{ctx, Ctx};

/// Applies the saved theme and menu mode to <html> before first paint. It
/// carries the page's nonce: the policy blocks inline scripts without one.
const PREFS_SCRIPT: &str = "try{var d=document.documentElement,t=localStorage.getItem('poposta-theme'),n=localStorage.getItem('poposta-nav');if(t)d.setAttribute('data-theme',t);if(n)d.setAttribute('data-nav',n);}catch(e){}";

pub fn shell(options: LeptosOptions) -> impl IntoView {
    view! {
        <!DOCTYPE html>
        <html lang="en">
            <head>
                <meta charset="utf-8"/>
                <meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover, interactive-widget=resizes-content"/>
                <meta name="description" content="PoPosta shared inbox"/>
                <link rel="icon" href="/favicon.svg" type="image/svg+xml"/>
                // Installable app (PWA) with notifications on iOS and Android.
                <link rel="manifest" href="/manifest.webmanifest"/>
                <link rel="apple-touch-icon" href="/icons/apple-touch-icon.png"/>
                <meta name="theme-color" content="#4b388e"/>
                <meta name="mobile-web-app-capable" content="yes"/>
                <meta name="apple-mobile-web-app-capable" content="yes"/>
                <meta name="apple-mobile-web-app-title" content="PoPosta"/>
                <meta name="apple-mobile-web-app-status-bar-style" content="default"/>
                <script src="/pwa.js" defer></script>
                <script nonce=leptos::nonce::use_nonce() inner_html=PREFS_SCRIPT></script>
                <meta name="color-scheme" content="light dark"/>
                <link rel="preconnect" href="https://fonts.googleapis.com"/>
                <link rel="stylesheet" href="https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600;700;800&display=swap"/>
                <AutoReload options=options.clone()/>
                <HydrationScripts options/>
                <MetaTags/>
            </head>
            <body>
                <App/>
            </body>
        </html>
    }
}

#[component]
pub fn App() -> impl IntoView {
    provide_meta_context();
    let ctx = Ctx::new();
    provide_context(ctx);
    api::track_loading(ctx.loading);

    // Load /me on the client, again whenever counts or memberships change
    // (debounced: bursts of live events coalesce into one request).
    let me_gen = RwSignal::new(0u64);
    Effect::new(move |_| {
        let v = ctx.me_version.get();
        me_gen.set(v);
        util::after(250, move || {
            if me_gen.get_untracked() != v {
                return;
            }
            spawn_local(async move {
                if let Ok(me) = api::get::<Me>("/me").await {
                    ctx.me.set(Some(me));
                }
            });
        });
    });
    // Start the live connection once signed in.
    Effect::new(move |started: Option<bool>| {
        if started == Some(true) {
            return true;
        }
        if ctx.me.with(|m| m.is_some()) {
            live::start(ctx);
            true
        } else {
            false
        }
    });

    view! {
        <Stylesheet id="leptos" href="/pkg/poposta.css"/>
        <Title text="PoPosta"/>
        <Router>
            <Routes fallback=|| view! { <div class="empty">"Page not found."</div> }>
                <Route path=path!("/login") view=LoginPage/>
                <Route path=path!("/") view=Home/>
                <ParentRoute path=path!("/admin") view=admin::AdminShell>
                    <Route path=path!("mailboxes/:slug") view=admin::ManageMailbox/>
                    <Route path=path!("mailboxes") view=admin::Mailboxes/>
                    <Route path=path!("bots/:id") view=admin::BotDetail/>
                    <Route path=path!("bots") view=admin::BotsPage/>
                    <Route path=path!("users/:id") view=admin::UserDetail/>
                    <Route path=path!("users") view=admin::Users/>
                    <Route path=path!("invites/:email") view=admin::InviteDetail/>
                    <Route path=path!("domains") view=admin::Mailboxes/>
                    <Route path=path!("work-hours") view=admin::WorkHoursPage/>
                    <Route path=path!("system") view=admin::System/>
                    <Route path=path!("audit") view=admin::AuditLog/>
                    <Route path=path!("backup") view=backup::BackupPage/>
                    <Route path=path!("") view=admin::Mailboxes/>
                </ParentRoute>
                <ParentRoute path=path!("/i/:inbox") view=shell::MailShell>
                    <Route path=path!("t/:thread") view=thread::ThreadPage/>
                    <Route path=path!("overview") view=overview::OverviewPage/>
                    <Route path=path!("contacts") view=contacts::AddressBook/>
                    <Route path=path!("templates") view=templates::TemplatesPage/>
                    <Route path=path!("stats") view=stats::StatsPage/>
                    <Route path=path!("health/reports") view=health::ReportsPage/>
                    <Route path=path!("health") view=health::HealthPage/>
                    <Route path=path!("label/:label") view=mailbox::MailboxPage/>
                    <Route path=path!("search") view=mailbox::MailboxPage/>
                    <Route path=path!(":folder") view=mailbox::MailboxPage/>
                    <Route path=path!("") view=mailbox::MailboxPage/>
                </ParentRoute>
            </Routes>
            <shell::ComposeModal/>
            <ui::LoadingIndicator/>
            <ui::NewMailBlink/>
            {move || ctx.avatar_editor.get().then(|| view! { <avatar::AvatarEditor/> })}
        </Router>
    }
}

#[component]
fn Home() -> impl IntoView {
    let ctx = ctx();
    let navigate = use_navigate();
    Effect::new(move |_| {
        if let Some(me) = ctx.me.get() {
            // The personal start page, if it still points at a mailbox I can open.
            let start = me.start_path.clone().filter(|p| {
                p.starts_with("/i/all/") || me.inboxes.iter().any(|i| p.starts_with(&format!("/i/{}/", i.slug)))
            });
            let last = util::get_pref("last-inbox").filter(|s| me.inboxes.iter().any(|i| i.slug == *s));
            let target = match (start, last, me.inboxes.first()) {
                (Some(p), _, _) => p,
                (None, Some(s), _) => format!("/i/{s}/inbox"),
                (None, None, Some(i)) => format!("/i/{}/inbox", i.slug),
                _ => "/i/all/inbox".to_string(),
            };
            navigate(&target, Default::default());
        }
    });
    view! { <div class="boot"><span inner_html=util::LOGO></span><p>"Loading your inboxes…"</p></div> }
}

#[component]
fn LoginPage() -> impl IntoView {
    let q = use_query_map();
    let href = move || {
        let ret = q.read().get("return_to").unwrap_or_else(|| "/".into());
        format!("/auth/login?return_to={}", api::enc(&ret))
    };
    view! {
        <Title text="Sign in — PoPosta"/>
        <div class="login">
            <div class="login-card">
                <div class="brand login-brand"><span inner_html=util::LOGO></span><span>"PoPosta"</span></div>
                <h1>"Shared inboxes for your team"</h1>
                <p>"Every mailbox is a group inbox. Sign in with your company account to see the inboxes you belong to."</p>
                <a class="primary login-button" href=href rel="external">"Sign in"</a>
                <small>"You'll be sent to your company's sign-in page and brought back here."</small>
            </div>
        </div>
    }
}

/// Inboxes where the user may send, as (inbox, addresses).
pub(crate) fn sendable(me: &Me) -> Vec<(poposta_api_types::InboxInfo, Vec<String>)> {
    me.inboxes
        .iter()
        .filter(|i| i.role >= Role::Drafter)
        .map(|i| {
            let mut a = vec![i.address.clone()];
            a.extend(i.aliases.iter().map(|x| x.address.clone()));
            (i.clone(), a)
        })
        .collect()
}

#[cfg(feature = "hydrate")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn hydrate() {
    console_error_panic_hook::set_once();
    leptos::mount::hydrate_body(App);
}

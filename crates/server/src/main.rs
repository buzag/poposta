//! PoPosta backend: the only client of Stalwart and of the identity provider.
//! Serves the versioned API (/api/v1), the live WebSocket (/api/v1/live),
//! OIDC login (/auth/*) and the server-rendered Leptos web app.

mod access;
mod actions;
mod admin;
mod auth;
mod bots;
mod config;
mod error;
mod html;
mod live;
mod mailindex;
mod mcp;
mod readstate;
mod seed;
mod send;
mod signatures;
mod threads;

use axum::{
    routing::{delete, get, post, put},
    Router,
};
use leptos::prelude::*;
use leptos_axum::{generate_route_list, LeptosRoutes};
use poposta_stalwart::Stalwart;
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::sync::Arc;
use tracing_subscriber::EnvFilter;

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub st: Arc<Stalwart>,
    pub cfg: Arc<config::Config>,
    pub hub: Arc<live::Hub>,
    pub oidc: Arc<auth::OidcHolder>,
    pub leptos_options: LeptosOptions,
}

impl axum::extract::FromRef<AppState> for LeptosOptions {
    fn from_ref(s: &AppState) -> Self {
        s.leptos_options.clone()
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,sqlx=warn,tower_http=warn")))
        .init();

    let cfg = Arc::new(config::Config::from_env()?);
    let db = PgPoolOptions::new().max_connections(20).connect(&cfg.database_url).await?;
    sqlx::migrate!("./migrations").run(&db).await?;

    let st = Arc::new(Stalwart::new(cfg.stalwart.clone()));

    if std::env::args().any(|a| a == "seed") {
        seed::run(&db, &st, &cfg).await?;
        return Ok(());
    }

    let hub = live::Hub::new(db.clone());
    let (settings, source) = auth::startup_settings(&cfg, &db).await?;
    tracing::info!(issuer = %settings.issuer, source, "sign-in provider");
    let oidc = Arc::new(auth::OidcHolder::new(auth::Oidc::discover(settings, &cfg.public_url, 30).await?, source));

    let conf = get_configuration(None)?;
    let leptos_options = conf.leptos_options;
    let addr = leptos_options.site_addr;
    let routes = generate_route_list(poposta_web::App);

    let state = AppState { db, st, cfg, hub: hub.clone(), oidc, leptos_options: leptos_options.clone() };

    // Background work: Postgres LISTEN fan-out, presence expiry, Stalwart sync,
    // held sends, IdP session checks, reconciler and retention.
    live::spawn(state.clone());
    mailindex::spawn(state.clone());
    send::spawn_sender(state.clone());
    auth::spawn_idp_refresh(state.clone());
    admin::spawn_reconciler(state.clone());

    let api = Router::new()
        .route("/me", get(threads::me))
        .route("/threads", get(threads::list))
        .route("/threads/{inbox}/{thread}", get(threads::detail))
        .route("/threads/actions", post(actions::apply))
        .route("/undo/{token}", post(actions::undo))
        .route("/read-all", post(readstate::mark_all_read))
        .route("/search", get(threads::search))
        .route("/sync", get(live::sync))
        .route("/live", get(live::ws))
        .route("/messages", post(send::send))
        .route("/messages/{id}", delete(send::undo_send))
        .route("/drafts", post(send::create_draft))
        .route("/drafts/{id}", put(send::save_draft).delete(send::delete_draft).get(send::get_draft))
        .route("/drafts/{id}/takeover", post(send::take_over))
        .route("/attachments/{inbox}/{blob}/{name}", get(threads::attachment))
        .route("/image-proxy", get(html::image_proxy))
        .route("/inboxes/{inbox}/labels", post(actions::create_label))
        .route("/inboxes/{inbox}/labels/{label}", delete(actions::delete_label).put(actions::update_label))
        .route("/inboxes/{inbox}/members", get(admin::inbox_members))
        .route("/inboxes/{inbox}/signature", get(signatures::get))
        .route("/inboxes/{inbox}/signature/mine", put(signatures::put_mine))
        .route("/me/preferences", put(threads::put_preferences))
        .route("/admin/inboxes/{inbox}/signature", put(admin::set_mailbox_signature))
        .route("/admin/inboxes/{inbox}/aliases/{address}/name", put(admin::update_alias))
        .route("/admin/users/{id}/memberships", put(admin::set_user_membership))
        .route("/admin/overview", get(admin::overview))
        .route("/admin/inboxes", post(admin::create_inbox))
        .route("/admin/inboxes/{inbox}", put(admin::update_inbox).delete(admin::delete_inbox))
        .route("/admin/inboxes/{inbox}/invites", post(admin::invite))
        .route("/admin/inboxes/{inbox}/members", put(admin::change_role))
        .route("/admin/inboxes/{inbox}/aliases", post(admin::add_alias))
        .route("/admin/inboxes/{inbox}/aliases/{address}", delete(admin::remove_alias))
        .route("/admin/audit", get(admin::audit_handler))
        .route("/admin/users", get(admin::users))
        .route("/admin/auth", get(admin::auth_settings))
        .route("/admin/auth/pending", put(admin::set_pending_auth).delete(admin::discard_pending_auth))
        .route("/admin/users/{id}", get(admin::user_detail).put(admin::update_user).delete(admin::delete_user))
        .route("/admin/users/{id}/sessions/{session}", delete(admin::sign_out_session))
        .route("/admin/invites/{email}", delete(admin::delete_invite))
        .route("/admin/invites/{email}/memberships", put(admin::set_invite_membership))
        .route("/admin/users/{id}/signout", post(admin::sign_out_user))
        .route("/admin/system", get(admin::system))
        .route("/admin/invites", post(admin::admin_invite))
        .route("/admin/inboxes/{inbox}/icon", put(admin::set_icon))
        .route("/admin/domains", get(admin::domains).post(admin::add_domain))
        .route("/admin/domains/{name}", delete(admin::delete_domain))
        .route("/bots", get(bots::list).post(bots::create))
        .route("/bots/{id}", get(bots::get).put(bots::update).delete(bots::delete))
        .route("/bots/{id}/key", post(bots::regenerate_key).delete(bots::delete_key))
        .route("/bots/{id}/memberships", put(bots::membership))
        .route(
            "/inboxes/{inbox}/upload",
            post(send::upload).layer(axum::extract::DefaultBodyLimit::max(send::MAX_UPLOAD + 1024)),
        );

    let app = Router::new()
        .nest("/api/v1", api)
        .route("/auth/login", get(auth::login))
        .route("/auth/callback", get(auth::callback))
        .route("/auth/test", get(auth::test_login))
        .route("/auth/logout", post(auth::logout).get(auth::logout))
        .route("/healthz", get(|| async { "ok" }))
        .route("/mcp", post(mcp::handle).get(mcp::get))
        .route("/api/docs", get(api_docs))
        .leptos_routes(&state, routes, {
            let opts = leptos_options.clone();
            move || poposta_web::shell(opts.clone())
        })
        .fallback(leptos_axum::file_and_error_handler::<AppState, _>(poposta_web::shell))
        .layer(tower_http::compression::CompressionLayer::new())
        // The /pkg bundle keeps the same file names across builds: make
        // browsers revalidate (a cheap 304) instead of running a stale app.
        // Responses that set their own Cache-Control keep it.
        .layer(tower_http::set_header::SetResponseHeaderLayer::if_not_present(
            axum::http::header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("no-cache"),
        ))
        .with_state(state);

    tracing::info!("PoPosta listening on http://{addr}");
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await?;
    Ok(())
}

/// The bot API documentation, with this server's URL filled in.
async fn api_docs(axum::extract::State(s): axum::extract::State<AppState>) -> axum::response::Html<String> {
    axum::response::Html(include_str!("api_docs.html").replace("{{BASE}}", s.cfg.public_url.trim_end_matches('/')))
}

//! PoPosta backend: the only client of Stalwart and of the identity provider.
//! Serves the versioned API (/api/v1), the live WebSocket (/api/v1/live),
//! OIDC login (/auth/*) and the server-rendered Leptos web app.

// Release builds of the Leptos route tree need more than the default 128.
#![recursion_limit = "256"]

mod access;
mod actions;
mod admin;
mod adminkeys;
mod activity;
mod contacts;
mod auth;
mod bots;
mod cli;
mod config;
mod dns;
mod error;
mod extraca;
mod firstadmin;
mod health;
mod html;
mod import;
mod invitemail;
mod live;
mod mailindex;
mod mcp;
mod mcp_admin;
mod outbound;
mod overview;
mod readstate;
mod reports;
mod retention;
mod security;
mod seed;
mod send;
mod sender_avatars;
mod setup;
mod signatures;
mod templates;
mod stats;
mod threads;
mod ops;
mod webaccess;
mod backup;
mod push;
mod tls;
mod workhours;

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
    /// Hash of the one-time setup link's token (only valid in setup mode).
    pub setup_token_hash: Arc<String>,
    pub leptos_options: LeptosOptions,
}

impl axum::extract::FromRef<AppState> for LeptosOptions {
    fn from_ref(s: &AppState) -> Self {
        s.leptos_options.clone()
    }
}

/// "0.2.0", or "0.2.0 (3f2a1bc)" when the build set POPOSTA_BUILD (the
/// release pipeline and the Docker image pass the git commit).
fn version() -> String {
    match option_env!("POPOSTA_BUILD").filter(|b| !b.is_empty()) {
        Some(build) => format!("{} ({build})", env!("CARGO_PKG_VERSION")),
        None => env!("CARGO_PKG_VERSION").to_string(),
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    match cli::ask(args.get(1..).unwrap_or_default()) {
        cli::Ask::Help => {
            print!("{}", cli::HELP);
            return Ok(());
        }
        cli::Ask::Version => {
            println!("poposta-server {}", version());
            return Ok(());
        }
        cli::Ask::Unknown(c) => {
            eprintln!("poposta-server: unknown command: {c} (poposta-server --help lists them)");
            std::process::exit(64);
        }
        cli::Ask::Run => {}
    }

    let cmd = args.get(1).map(String::as_str).unwrap_or("");
    let report = matches!(cmd, "preflight" | "doctor" | "dns-records" | "audit" | "upgrade-check");
    if report {
        // Reports print to stdout (maybe JSON): log lines go to stderr, and only problems.
        tracing_subscriber::fmt().with_env_filter(EnvFilter::new("warn,sqlx=error")).with_writer(std::io::stderr).init();
    } else {
        tracing_subscriber::fmt()
            .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,sqlx=warn,tower_http=warn")))
            .init();
    }
    if cmd == "preflight" {
        return ops::preflight(&args[2..]).await;
    }
    if cmd == "upgrade-check" {
        return ops::upgrade_check(&args[2..]).await;
    }

    if let Some(cmd) = args.get(1).filter(|c| c.starts_with("stalwart-")) {
        return setup::run(cmd, &args[2..]).await;
    }

    // The doctor reports a problem with the file itself.
    if !report {
        extraca::init()?;
    }
    let cfg = Arc::new(config::Config::from_env()?);
    if cmd == "dns-records" {
        return ops::dns_records(&cfg, &args[2..]).await;
    }
    let db = PgPoolOptions::new().max_connections(20).connect(&cfg.database_url).await?;
    if cmd == "doctor" {
        return ops::doctor(&db, &cfg, &args[2..]).await;
    }
    if cmd == "audit" {
        return ops::audit(&db, &args[2..]).await;
    }
    sqlx::migrate!("./migrations").run(&db).await?;

    let st = Arc::new(Stalwart::new(cfg.stalwart.clone()));
    let mta_st = st.clone();

    if args.get(1).map(String::as_str) == Some("seed") {
        seed::run(&db, &st, &cfg).await?;
        return Ok(());
    }
    if args.get(1).map(String::as_str) == Some("create-mailbox") {
        return admin::create_mailbox_cli(&db, &st, &args[2..]).await;
    }
    if args.get(1).map(String::as_str) == Some("import-mbox") {
        return import::cli(&db, &st, &args[2..]).await;
    }
    if args.get(1).map(String::as_str) == Some("restore-mail-files") {
        return backup::restore_mail_files_cli(&db, &cfg.database_url, &args[2..]).await;
    }
    if args.get(1).map(String::as_str) == Some("admin-key") {
        return adminkeys::cli(&db, &cfg, &args[2..]).await;
    }
    if args.get(1).map(String::as_str) == Some("sign-in-link") {
        return adminkeys::sign_in_link_cli(&db, &cfg, &args[2..]).await;
    }
    tracing::info!(version = %version(), "starting PoPosta");
    adminkeys::first_start(&db, &cfg).await.map_err(|e| anyhow::anyhow!("first admin key: {e}"))?;

    let hub = live::Hub::new(db.clone());
    let (settings, source) = auth::startup_settings(&cfg, &db).await?;
    let setup_token = auth::random_token();
    let oidc = match settings {
        Some(settings) => {
            tracing::info!(issuer = %settings.issuer, source, "sign-in provider");
            ops::remove_state_file(ops::SETUP_LINK_FILE);
            Some(auth::Oidc::discover(settings, &cfg.public_url, 30).await?)
        }
        None => {
            tracing::warn!("no sign-in provider configured: starting in setup mode");
            auth::announce_setup(&cfg, &setup_token);
            None
        }
    };
    let oidc = Arc::new(auth::OidcHolder::new(oidc, source));

    let web_access = Arc::new(webaccess::WebAccess::from_env()?);
    tracing::info!("web access: {}", web_access.describe());
    webaccess::set_global(web_access.clone());
    if let Some((gw, net)) = web_access.risky_gateway() {
        tracing::warn!(
            "POPOSTA_WEB_ALLOW includes {net}, which contains this container's gateway {gw}: connections forwarded by Docker's port proxy come from there, so the internet may get in. Allow your LAN's exact range instead (for example 192.168.1.0/24)"
        );
    }

    if let Some(gw) = web_access.gateway_trusted() {
        tracing::warn!(
            "POPOSTA_TRUSTED_PROXIES includes this container's gateway {gw}: every connection Docker's port proxy forwards looks like that proxy, and its X-Forwarded-For is believed. Publish the web port for the proxy's host only (-p 127.0.0.1:3000:3000)."
        );
    }

    let conf = get_configuration(None)?;
    let leptos_options = conf.leptos_options;
    let addr = leptos_options.site_addr;
    let routes = generate_route_list(poposta_web::App);

    let state = AppState {
        db,
        st,
        cfg,
        hub: hub.clone(),
        oidc,
        setup_token_hash: Arc::new(auth::hash_token(&setup_token)),
        leptos_options: leptos_options.clone(),
    };

    // Background work: Postgres LISTEN fan-out, presence expiry, Stalwart sync,
    // held sends, IdP session checks, reconciler and retention.
    if let Err(e) = access::load_avatars(&state.db).await {
        tracing::warn!(error = %e, "could not load profile pictures");
    }
    live::spawn(state.clone());
    sender_avatars::spawn(state.clone());
    mailindex::spawn(state.clone());
    send::spawn_sender(state.clone());
    auth::spawn_idp_refresh(state.clone());
    admin::spawn_reconciler(state.clone());
    health::spawn(state.clone());
    reports::spawn(state.clone());
    retention::spawn(state.clone());
    backup::spawn(state.clone());

    let api = Router::new()
        .route("/me", get(threads::me))
        .route("/overview", get(overview::get))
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
        .route("/messages/{inbox}/{email}/original", get(threads::original))
        .route("/image-proxy", get(html::image_proxy))
        .route("/inboxes/{inbox}/labels", post(actions::create_label))
        .route("/inboxes/{inbox}/labels/{label}", delete(actions::delete_label).put(actions::update_label))
        .route("/inboxes/{inbox}/members", get(admin::inbox_members))
        .route("/inboxes/{inbox}/signature", get(signatures::get))
        .route("/inboxes/{inbox}/signature/mine", put(signatures::put_mine))
        .route("/inboxes/{inbox}/templates", get(templates::list).post(templates::create))
        .route("/templates/{id}", get(templates::get).put(templates::update).delete(templates::delete))
        .route("/me/preferences", put(threads::put_preferences))
        .route("/me/avatar", put(activity::set_avatar).delete(activity::remove_avatar))
        .route("/users/{id}/avatar", get(activity::avatar))
        .route("/sender-avatars/{key}", get(sender_avatars::serve))
        .route("/inboxes/{inbox}/activity", get(activity::feed))
        .route("/health", get(health::notices))
        .route("/inboxes/{inbox}/health", get(health::mailbox))
        .route("/inboxes/{inbox}/reports", get(reports::get))
        .route("/inboxes/{inbox}/reports/settings", put(reports::set))
        .route("/admin/storage", get(health::storage))
        .route("/admin/diagnostics/run", post(health::run_now))
        .route("/inboxes/{inbox}/stats", get(stats::get))
        .route("/inboxes/{inbox}/sender-kinds", put(stats::set_sender_kind))
        .route("/inboxes/{inbox}/work-hours", get(workhours::get).put(workhours::put))
        .route("/work-hours", get(workhours::get_server).put(workhours::put_server))
        .route("/public-holidays/{country}", get(workhours::public_holidays))
        .route("/retention", get(retention::get_global).put(retention::put_global))
        .route("/inboxes/{inbox}/retention", get(retention::get).put(retention::put))
        .route("/me/notifications", get(push::settings).put(push::update))
        .route("/me/push", post(push::subscribe))
        .route("/me/push/test", post(push::test))
        .route("/me/push/{id}", delete(push::remove))
        .route("/admin/backup", get(backup::overview).put(backup::save))
        .route("/admin/backup/test", post(backup::test))
        .route("/admin/backup/run", post(backup::run_now))
        .route("/contacts", get(contacts::list))
        .route("/contacts/automatic", post(contacts::make_automatic))
        .route("/contacts/{id}", put(contacts::update).delete(contacts::delete))
        .route("/inboxes/{inbox}/contacts", post(contacts::create))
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
        .route("/admin/audit/size", get(admin::audit_size))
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
        .route("/admin/domains/{name}/catch-all", put(admin::set_catch_all))
        .route("/admin/bots", get(bots::list).post(bots::create))
        .route("/admin/inboxes/{inbox}/bots", get(bots::for_inbox))
        .route("/bots/{id}", get(bots::get).put(bots::update).delete(bots::delete))
        .route("/bots/{id}/key", post(bots::new_key).delete(bots::revoke_key))
        .route(
            "/inboxes/{inbox}/upload",
            post(send::upload).layer(axum::extract::DefaultBodyLimit::max(send::MAX_UPLOAD + 1024)),
        );

    let public_url = state.cfg.public_url.clone();
    let limits = Arc::new(security::Limits { access: web_access.clone(), limiter: Default::default(), warned: Default::default() });
    let app = Router::new()
        .nest("/api/v1", api)
        .route("/auth/login", get(auth::login))
        .route("/auth/callback", get(auth::callback))
        .route("/auth/test", get(auth::test_login))
        .route("/auth/logout", post(auth::logout).get(auth::logout_page))
        .route("/setup/{token}", get(auth::setup_login))
        .route("/auth/link/{token}", get(auth::link_login))
        .route("/healthz", get(|| async { "ok" }))
        .route("/.well-known/mta-sts.txt", get(tls::mta_sts))
        .route("/mcp", post(mcp::handle).get(mcp::get))
        .route("/api/docs", get(api_docs))
        .leptos_routes(&state, routes, {
            let opts = leptos_options.clone();
            move || {
                security::pass_script_nonce();
                poposta_web::shell(opts.clone())
            }
        })
        .fallback(leptos_axum::file_and_error_handler::<AppState, _>(|opts| {
            security::pass_script_nonce();
            poposta_web::shell(opts)
        }))
        .layer(tower_http::compression::CompressionLayer::new())
        // The /pkg bundle keeps the same file names across builds: make
        // browsers revalidate (a cheap 304) instead of running a stale app.
        // Responses that set their own Cache-Control keep it.
        .layer(tower_http::set_header::SetResponseHeaderLayer::if_not_present(
            axum::http::header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("no-cache"),
        ))
        .with_state(state)
        .layer(axum::middleware::from_fn_with_state(Arc::new(public_url.clone()), security::same_origin))
        .layer(axum::middleware::from_fn_with_state(public_url.starts_with("https://"), security::headers))
        .layer(axum::middleware::from_fn_with_state(limits, security::limit))
        // Private web mode: outermost, so nothing else runs for a refused visitor.
        .layer(axum::middleware::from_fn_with_state(web_access, webaccess::guard));

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    match tls::TlsConfig::from_env(&public_url)? {
        // Built-in HTTPS on :443; plain HTTP only redirects (and answers
        // the local health check).
        Some(mut tls_cfg) => {
            tls_cfg.extra_names = tls::extra_names(&mta_st, &tls_cfg.domain).await;
            let http = app.clone().layer(axum::middleware::from_fn_with_state(public_url, tls::redirect_to_https));
            tracing::info!("PoPosta listening on http://{addr} (redirects to HTTPS)");
            tokio::spawn(async move {
                if let Err(e) = axum::serve(listener, http.into_make_service_with_connect_info::<std::net::SocketAddr>()).await {
                    tracing::error!(error = %e, "HTTP listener stopped");
                }
            });
            tls::serve(tls_cfg, app, mta_st).await?;
        }
        None => {
            tracing::info!("PoPosta listening on http://{addr}");
            axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await?;
        }
    }
    Ok(())
}

/// The bot API documentation, with this server's URL filled in.
async fn api_docs(axum::extract::State(s): axum::extract::State<AppState>) -> axum::response::Html<String> {
    axum::response::Html(include_str!("api_docs.html").replace("{{BASE}}", s.cfg.public_url.trim_end_matches('/')))
}

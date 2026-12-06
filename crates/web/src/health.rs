//! Server health of one mailbox, for everyone who uses it: the mail server,
//! the outgoing queue and the disk, the spam blocklists, and the DNS records
//! of the mailbox's domain. Users see it first and can tell an admin.

use crate::api;
use crate::state::ctx;
use crate::util::{self, icon};
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_meta::Title;
use leptos_router::hooks::use_params_map;
use poposta_api_types::{ActionResult, DiskUsage, HealthCheck, HealthStatus, MailboxHealth};

/// Notes ("works, could be better", e.g. no MTA-STS) get a hollow amber
/// dot: not a problem, but not green either.
fn dot_class(s: HealthStatus) -> &'static str {
    match s {
        HealthStatus::Fail => "status-dot fail",
        HealthStatus::Warn => "status-dot warn",
        HealthStatus::Note => "status-dot note",
        HealthStatus::Ok => "status-dot ok",
    }
}

/// A disk's fill level as a bar, with the "full in N days" forecast.
#[component]
pub fn DiskMeter(disk: DiskUsage) -> impl IntoView {
    let pct = disk.used_bytes as f64 * 100.0 / disk.total_bytes.max(1) as f64;
    let free = disk.total_bytes - disk.used_bytes;
    let red = pct >= 95.0 || disk.days_left.is_some_and(|d| d <= 7.0);
    let amber = pct >= 85.0 || disk.days_left.is_some_and(|d| d < 31.0);
    let class = if red { "meter fail" } else if amber { "meter warn" } else { "meter" };
    view! {
        <div class="disk">
            <div class="disk-head">
                <strong>{format!("Disk space ({})", disk.path)}</strong>
                <span>{format!("{pct:.0}% used, {} free of {}", util::human_size(free), util::human_size(disk.total_bytes))}</span>
            </div>
            <div class=class><span style=format!("width: {pct:.1}%")></span></div>
            <small class="muted">{match disk.days_left {
                Some(d) => format!("Full in about {d:.0} days at the growth rate of the last days"),
                None => "Not filling up (or not enough history yet for a forecast)".to_string(),
            }}</small>
        </div>
    }
}

fn rows(checks: Vec<HealthCheck>) -> impl IntoView {
    view! {
        <table class="health-table">
            {checks.into_iter().map(|c| view! {
                <tr>
                    <td class="dot-cell"><span class=dot_class(c.status)></span></td>
                    <th>{c.title}</th>
                    <td>{c.detail}</td>
                </tr>
            }).collect_view()}
        </table>
    }
}

fn worst(checks: &[HealthCheck]) -> HealthStatus {
    checks.iter().map(|c| c.status).max().unwrap_or(HealthStatus::Ok)
}

#[component]
pub fn HealthPage() -> impl IntoView {
    let ctx = ctx();
    let params = use_params_map();
    let slug = Memo::new(move |_| params.read().get("inbox").unwrap_or_else(|| "all".into()));
    let health = RwSignal::new(None::<MailboxHealth>);
    let tick = RwSignal::new(0u64);
    Effect::new(move |_| {
        if let Ok(h) = set_interval_with_handle(move || tick.update(|n| *n += 1), std::time::Duration::from_secs(60)) {
            on_cleanup(move || h.clear());
        }
    });
    Effect::new(move |_| {
        let (s, _) = (slug.get(), tick.get());
        if s == "all" {
            return;
        }
        spawn_local(async move {
            match api::get::<MailboxHealth>(&format!("/inboxes/{}/health", api::enc(&s))).await {
                Ok(h) => health.set(Some(h)),
                Err(e) => ctx.error(&e),
            }
        });
    });
    let run = move |_| {
        spawn_local(async move {
            match api::post::<_, ActionResult>("/admin/diagnostics/run", &()).await {
                Ok(r) => {
                    ctx.toast(r.message, None);
                    // The checks take up to a minute; look again then.
                    for wait in [15_000, 40_000, 70_000] {
                        util::after(wait, move || tick.update(|n| *n += 1));
                    }
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    view! {
        <Title text="Server health — PoPosta"/>
        <section class="stats-page health-page">
            <div class="mail-controls">
                <div class="toolbar">
                    <span class="list-heading">"Server health"</span>
                    {move || health.get().map(|h| view! {
                        <span class="muted">{if h.display_name.is_empty() || h.display_name == h.address { h.address.clone() } else { format!("{} · {}", h.display_name, h.address) }}</span>
                    })}
                </div>
                <div class="toolbar">
                    {move || health.get().filter(|h| h.can_run).map(|_| view! {
                        <button class="icon-text" on:click=run><i inner_html=icon("refresh")></i>"Check now"</button>
                    })}
                </div>
            </div>
            <div class="stats-body">
                {move || {
                    if slug.get() == "all" {
                        return view! { <div class="empty">"Open a mailbox to see its server health."</div> }.into_any();
                    }
                    let Some(h) = health.get() else { return view! { <div class="empty">"Loading…"</div> }.into_any() };
                    let (summary, class) = match h.status {
                        HealthStatus::Fail => ("Mail is not working properly. Please tell your administrator.", "fail"),
                        HealthStatus::Warn => ("Something needs attention. Please tell your administrator.", "warn"),
                        _ => ("Everything is working.", "ok"),
                    };
                    let checked = h.checked_at;
                    let no_results = checked.is_none();
                    let server_worst = worst(&h.server);
                    let lists_worst = worst(&h.blocklists);
                    let dns_worst = worst(&h.dns);
                    view! {
                        <p class=format!("health-summary big {class}")><span class=dot_class(h.status)></span>{summary}</p>
                        {no_results.then(|| view! { <p class="muted">"The first checks run a few minutes after the server starts."</p> })}
                        <section class="card">
                            <div class="card-head"><h2><span class=dot_class(server_worst)></span>"Mail server"</h2></div>
                            {rows(h.server.clone())}
                            <div class="disk-list">
                                {h.disks.clone().into_iter().map(|d| view! { <DiskMeter disk=d/> }).collect_view()}
                            </div>
                            {h.mailbox_bytes.map(|b| view! { <p class="muted small">{format!("This mailbox takes {} of it.", util::human_size(b))}</p> })}
                        </section>
                        <section class="card">
                            <div class="card-head">
                                <h2><span class=dot_class(lists_worst)></span>"Spam blocklists"</h2>
                                <span class="muted small">"The server's address and @"{h.domain.clone()}</span>
                            </div>
                            <p class="hint">"If the server or the domain is on one of these lists, mail sent from here may be rejected or land in spam."</p>
                            {rows(h.blocklists.clone())}
                        </section>
                        <section class="card">
                            <div class="card-head">
                                <h2><span class=dot_class(dns_worst)></span>{format!("DNS of {}", h.domain)}</h2>
                                <span class="muted small">{format!("Used by {}", h.address)}</span>
                            </div>
                            <p class="hint">"These records make mail for @"{h.domain.clone()}" reach this server, and let receivers check that mail sent from here is genuine."</p>
                            {rows(h.dns.clone())}
                        </section>
                        <p class="muted small legend">
                            <span class="part"><span class="status-dot ok"></span>"OK"</span>
                            <span class="part"><span class="status-dot note"></span>"Works, could be better"</span>
                            <span class="part"><span class="status-dot warn"></span>"Needs attention"</span>
                            <span class="part"><span class="status-dot fail"></span>"Not working"</span>
                        </p>
                        {checked.map(|t| view! { <p class="muted small">{format!("Checked {} · the server checks itself every 15 minutes, DNS and blocklists every hour", util::full_time(t))}</p> })}
                    }.into_any()
                }}
            </div>
        </section>
    }
}

/// A small coloured dot for the mailbox's server health (green, amber, red),
/// refreshed every 5 minutes. Shown next to Server health in the menu.
/// No tooltip: it would stick out of the menu and make it scroll.
/// `problems_only`: shown only when something needs attention (on the ⋮
/// button of the top tabs).
#[component]
pub fn HealthDot(slug: Memo<String>, #[prop(optional)] problems_only: bool) -> impl IntoView {
    let status = RwSignal::new(None::<HealthStatus>);
    let tick = RwSignal::new(0u64);
    Effect::new(move |_| {
        if let Ok(h) = set_interval_with_handle(move || tick.update(|n| *n += 1), std::time::Duration::from_secs(5 * 60)) {
            on_cleanup(move || h.clear());
        }
    });
    Effect::new(move |_| {
        let (s, _) = (slug.get(), tick.get());
        if s == "all" {
            status.set(None);
            return;
        }
        spawn_local(async move {
            if let Ok(h) = api::get::<MailboxHealth>(&format!("/inboxes/{}/health", api::enc(&s))).await {
                status.set(h.checked_at.map(|_| h.status));
            }
        });
    });
    move || status.get().filter(|st| !problems_only || matches!(st, HealthStatus::Warn | HealthStatus::Fail)).map(|st| {
        let label = match st {
            HealthStatus::Fail => "Server health: problem",
            HealthStatus::Warn => "Server health: needs attention",
            _ => "Server health: OK",
        };
        view! { <span class=dot_class(st) role="img" aria-label=label></span> }
    })
}

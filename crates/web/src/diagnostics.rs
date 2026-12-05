//! Admin → Diagnostics: the server's own health checks (disk, mail server,
//! queue, DNS records per domain, blocklists), with what users are told.

use crate::api;
use crate::state::ctx;
use crate::util::{self, icon};
use leptos::prelude::*;
use leptos::task::spawn_local;
use poposta_api_types::{ActionResult, Diagnostics, HealthCheck, HealthStatus};

fn status_chip(s: HealthStatus) -> impl IntoView {
    let (class, text) = match s {
        HealthStatus::Ok => ("chip ok-chip", "OK"),
        HealthStatus::Note => ("chip", "Note"),
        HealthStatus::Warn => ("chip warn-chip", "Warning"),
        HealthStatus::Fail => ("chip danger-chip", "Problem"),
    };
    view! { <span class=class>{text}</span> }
}

fn dot_class(s: Option<HealthStatus>) -> &'static str {
    match s {
        None => "status-dot none",
        Some(HealthStatus::Fail) => "status-dot fail",
        Some(HealthStatus::Warn) => "status-dot warn",
        Some(HealthStatus::Note) => "status-dot note",
        Some(HealthStatus::Ok) => "status-dot ok",
    }
}

/// A dot for the worst of `checks`, with their results as the tooltip.
fn dot(checks: &[&HealthCheck]) -> impl IntoView {
    let worst = checks.iter().map(|c| c.status).max();
    let tip = if checks.is_empty() {
        "Not checked".to_string()
    } else {
        checks.iter().map(|c| format!("{}: {}", c.title, c.detail)).collect::<Vec<_>>().join("\n")
    };
    view! { <span class=dot_class(worst) role="img" aria-label=tip.clone() title=tip></span> }
}

/// The check's kind from its id ("dns:dkim:…" -> "dkim").
fn kind(c: &HealthCheck) -> &str {
    let k = c.id.split(':').nth(1).unwrap_or("");
    match k {
        "dmarc-rua" => "dmarc",
        "_smtp._tls" | "_mta-sts" => "tls",
        other => other,
    }
}

/// One line per domain (and one for the server) with a dot per area, so
/// many domains can be checked at a glance.
fn overview(checks: &[HealthCheck]) -> impl IntoView {
    let server: Vec<&HealthCheck> = checks.iter().filter(|c| c.section == "server").collect();
    let host_dns: Vec<&HealthCheck> = checks.iter().filter(|c| c.section == "dns" && c.domain.is_none()).collect();
    let ip_lists: Vec<&HealthCheck> = checks.iter().filter(|c| c.section == "blocklists" && c.domain.is_none()).collect();
    let mut domains: Vec<String> = checks.iter().filter_map(|c| c.domain.clone()).collect();
    domains.sort();
    domains.dedup();
    let pick = |f: &dyn Fn(&HealthCheck) -> bool| checks.iter().filter(|c| f(c)).collect::<Vec<_>>();
    let server_parts = [
        ("Mail server", server.iter().filter(|c| kind(c) == "stalwart").copied().collect::<Vec<_>>()),
        ("Disk", server.iter().filter(|c| kind(c) == "disk").copied().collect()),
        ("Queue", server.iter().filter(|c| kind(c) == "queue").copied().collect()),
        ("Reverse DNS", host_dns.clone()),
        ("IP blocklists", ip_lists.clone()),
    ];
    let mut all_server: Vec<&HealthCheck> = server.clone();
    all_server.extend(host_dns.iter().copied());
    all_server.extend(ip_lists.iter().copied());
    view! {
        <section class="card diag-overview">
            <div class="card-head"><h2>"Overview"</h2><span class="muted small">"Hover a dot for details · click a domain for all its checks"</span></div>
            <div class="table-wrap">
            <table class="overview">
                <thead><tr><th></th><th>"Domain"</th><th>"MX"</th><th>"SPF"</th><th>"DKIM"</th><th>"DMARC"</th><th>"TLS / MTA-STS"</th><th>"Blocklists"</th></tr></thead>
                <tbody>
                    <tr class="server-row">
                        <td>{dot(&all_server)}</td>
                        <td><a href="#diag-server">"Server"</a></td>
                        <td colspan="6" class="server-parts">
                            {server_parts.into_iter().map(|(label, cs)| view! { <span class="part">{dot(&cs)}{label}</span> }).collect_view()}
                        </td>
                    </tr>
                    {domains.into_iter().map(|d| {
                        let dns: Vec<&HealthCheck> = pick(&|c| c.section == "dns" && c.domain.as_deref() == Some(d.as_str()));
                        let lists: Vec<&HealthCheck> = pick(&|c| c.section == "blocklists" && c.domain.as_deref() == Some(d.as_str()));
                        let of = |k: &str| dns.iter().filter(|c| kind(c) == k).copied().collect::<Vec<_>>();
                        let mut all = dns.clone();
                        all.extend(lists.iter().copied());
                        let anchor = format!("#diag-{d}");
                        view! {
                            <tr>
                                <td>{dot(&all)}</td>
                                <td><a href=anchor>{d.clone()}</a></td>
                                <td>{dot(&of("mx"))}</td>
                                <td>{dot(&of("spf"))}</td>
                                <td>{dot(&of("dkim"))}</td>
                                <td>{dot(&of("dmarc"))}</td>
                                <td>{dot(&of("tls"))}</td>
                                <td>{dot(&lists)}</td>
                            </tr>
                        }
                    }).collect_view()}
                </tbody>
            </table>
            </div>
            <p class="muted small legend">
                <span class="part"><span class="status-dot ok"></span>"OK"</span>
                <span class="part"><span class="status-dot note"></span>"OK, with a suggestion"</span>
                <span class="part"><span class="status-dot warn"></span>"Needs attention"</span>
                <span class="part"><span class="status-dot fail"></span>"Not working"</span>
                <span class="part"><span class="status-dot none"></span>"Not checked"</span>
            </p>
        </section>
    }
}

#[component]
pub fn DiagnosticsPage() -> impl IntoView {
    let ctx = ctx();
    let data = RwSignal::new(None::<Diagnostics>);
    let reload = RwSignal::new(0u64);
    Effect::new(move |_| {
        let _ = reload.get();
        spawn_local(async move {
            match api::get::<Diagnostics>("/admin/diagnostics").await {
                Ok(d) => {
                    let running = d.running;
                    data.set(Some(d));
                    // Look again while a run is in progress.
                    if running {
                        util::after(4000, move || reload.update(|n| *n += 1));
                    }
                }
                Err(e) => ctx.error(&e),
            }
        });
    });
    let run = move |_| {
        spawn_local(async move {
            match api::post::<_, ActionResult>("/admin/diagnostics/run", &()).await {
                Ok(r) => {
                    ctx.toast(r.message, None);
                    util::after(1500, move || reload.update(|n| *n += 1));
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    let section = |title: String, anchor: String, checks: Vec<HealthCheck>| {
        let worst = checks.iter().map(|c| c.status).max().unwrap_or(HealthStatus::Ok);
        view! {
            <section class="card" id=anchor>
                <div class="card-head"><h2>{title}</h2>{status_chip(worst)}</div>
                <table class="kv diag">
                    {checks.into_iter().map(|c| view! {
                        <tr class=format!("st-{}", c.status.as_str())>
                            <th>{c.title.clone()}</th>
                            <td>
                                <span class="diag-detail">{status_chip(c.status)}" "{c.detail.clone()}</span>
                                {c.user_message.clone().map(|m| view! { <small class="diag-users"><i inner_html=icon("users")></i>"Users see: "{m}</small> })}
                            </td>
                        </tr>
                    }).collect_view()}
                </table>
            </section>
        }
    };
    view! {
        <div class="admin-body">
            <div class="page-head">
                <h1>"Diagnostics"</h1>
                <button class="icon-text" on:click=run disabled=move || data.with(|d| d.as_ref().map(|d| d.running).unwrap_or(false))>
                    <i inner_html=icon("refresh")></i>
                    {move || if data.with(|d| d.as_ref().map(|d| d.running).unwrap_or(false)) { "Checking…" } else { "Check now" }}
                </button>
            </div>
            <p class="muted">"PoPosta checks the server every 15 minutes and DNS and spam blocklists every hour. Problems marked “Users see” are shown as a banner to everyone using the affected mailboxes, so they know to contact you."</p>
            {move || data.get().map(|d| {
                let last = d.checks.iter().map(|c| c.checked_at).max();
                let summary = overview(&d.checks);
                // Server first, then one card per domain (its DNS and its
                // domain blocklists together).
                let mut groups: Vec<(String, String, Vec<HealthCheck>)> = Vec::new();
                for c in d.checks {
                    let (title, anchor) = match c.domain.as_deref() {
                        Some(dom) => (dom.to_string(), format!("diag-{dom}")),
                        None => ("Server".to_string(), "diag-server".to_string()),
                    };
                    match groups.iter_mut().find(|g| g.0 == title) {
                        Some(g) => g.2.push(c),
                        None => groups.push((title, anchor, vec![c])),
                    }
                }
                groups.sort_by_key(|g| (g.0 != "Server", g.0.clone()));
                view! {
                    {summary}
                    <section class="card">
                        <div class="card-head"><h2>"Disk"</h2></div>
                        <div class="disk-list">
                            {d.disk.into_iter().map(|k| {
                                let pct = k.used_bytes as f64 * 100.0 / k.total_bytes.max(1) as f64;
                                let class = if pct >= 95.0 { "meter fail" } else if pct >= 85.0 { "meter warn" } else { "meter" };
                                view! {
                                    <div class="disk">
                                        <div class="disk-head"><strong>{k.path.clone()}</strong>
                                            <span>{format!("{} of {} used ({pct:.0}%)", util::human_size(k.used_bytes), util::human_size(k.total_bytes))}</span></div>
                                        <div class=class><span style=format!("width: {pct:.1}%")></span></div>
                                        <small class="muted">{match k.days_left {
                                            Some(d) => format!("Full in about {d:.0} days at the growth rate of the last days"),
                                            None => "Not growing (or not enough history yet for a forecast)".to_string(),
                                        }}</small>
                                    </div>
                                }
                            }).collect_view()}
                        </div>
                    </section>
                    {if groups.is_empty() {
                        view! { <div class="empty">"No results yet: the first checks run shortly after the server starts. Use Check now to run them."</div> }.into_any()
                    } else {
                        groups.into_iter().map(|(t, a, c)| section(t, a, c)).collect_view().into_any()
                    }}
                    {last.map(|t| view! { <p class="muted small">{format!("Last checked {}", util::full_time(t))}</p> })}
                }
            })}
        </div>
    }
}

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
    let section = |title: String, checks: Vec<HealthCheck>| {
        let worst = checks.iter().map(|c| c.status).max().unwrap_or(HealthStatus::Ok);
        view! {
            <section class="card">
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
                let mut groups: Vec<(String, Vec<HealthCheck>)> = Vec::new();
                for c in d.checks {
                    let title = match (c.section.as_str(), c.domain.as_deref()) {
                        ("server", _) => "Server".to_string(),
                        ("dns", Some(dom)) => format!("DNS · {dom}"),
                        ("dns", None) => "DNS · mail server".to_string(),
                        ("blocklists", _) => "Spam blocklists".to_string(),
                        (other, _) => other.to_string(),
                    };
                    match groups.iter_mut().find(|g| g.0 == title) {
                        Some(g) => g.1.push(c),
                        None => groups.push((title, vec![c])),
                    }
                }
                view! {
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
                        groups.into_iter().map(|(t, c)| section(t, c)).collect_view().into_any()
                    }}
                    {last.map(|t| view! { <p class="muted small">{format!("Last checked {}", util::full_time(t))}</p> })}
                }
            })}
        </div>
    }
}

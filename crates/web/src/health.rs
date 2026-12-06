//! Server health of one mailbox, for everyone who uses it: the mail server,
//! the outgoing queue and the disk, the spam blocklists, and the DNS records
//! of the mailbox's domain. Users see it first and can tell an admin.

use crate::api;
use crate::state::ctx;
use crate::util::{self, icon};
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_meta::Title;
use leptos_router::components::A;
use leptos_router::hooks::use_params_map;
use poposta_api_types::{ActionResult, DiskUsage, HealthCheck, HealthStatus, MailReport, MailReports, MailboxHealth, ReportSettingsUpdate};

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
    let reports = RwSignal::new(None::<MailReports>);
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
            if let Ok(r) = api::get::<MailReports>(&format!("/inboxes/{}/reports", api::enc(&s))).await {
                reports.set(Some(r));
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
                        {move || reports.get().map(|r| view! { <ReportsCard r slug=slug.get()/> })}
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

fn pct(part: i64, whole: i64) -> String {
    if whole == 0 {
        return "–".into();
    }
    let p = part as f64 * 100.0 / whole as f64;
    if p > 99.5 && part < whole { "99%".into() } else { format!("{p:.0}%") }
}

/// How the reports look: TLS failures or our own mail failing DMARC need
/// attention; others failing DMARC (spoofing, rejected) is only a note.
fn reports_status(r: &MailReports) -> HealthStatus {
    let own_fail = r.dmarc.sources.iter().any(|s| s.ours && s.passed < s.messages);
    if r.tls.failed > 0 || own_fail {
        HealthStatus::Warn
    } else if r.dmarc.reports + r.tls.reports == 0 || r.dmarc.passed < r.dmarc.messages || !r.unreadable.is_empty() {
        HealthStatus::Note
    } else {
        HealthStatus::Ok
    }
}

/// The DMARC and TLS summaries, as rows.
fn summary_rows(r: &MailReports) -> Vec<HealthCheck> {
    let row = |status, title: &str, detail: String| HealthCheck {
        id: String::new(),
        section: String::new(),
        domain: None,
        status,
        title: title.into(),
        detail,
        user_message: None,
        checked_at: 0,
    };
    let mut out = Vec::new();
    let d = &r.dmarc;
    if d.reports == 0 {
        out.push(row(HealthStatus::Note, "DMARC", "No reports yet. Receivers send them daily to the rua= address of the DMARC record.".into()));
    } else {
        let others: i64 = d.sources.iter().filter(|s| !s.ours).map(|s| s.messages - s.passed).sum();
        let own: i64 = d.sources.iter().filter(|s| s.ours).map(|s| s.messages - s.passed).sum();
        out.push(row(
            if own > 0 { HealthStatus::Warn } else { HealthStatus::Ok },
            "DMARC",
            format!("{} reports from {} · {} messages, {} passed", d.reports, d.reporters.join(", "), d.messages, pct(d.passed, d.messages)),
        ));
        if own > 0 {
            out.push(row(HealthStatus::Warn, "Mail from this server", format!("{own} messages failed DMARC: check DKIM and SPF")));
        }
        if others > 0 {
            let n = d.sources.iter().filter(|s| !s.ours && s.passed < s.messages).count();
            out.push(row(
                HealthStatus::Note,
                "Mail from elsewhere",
                format!("{others} messages from {n} other addresses failed DMARC: someone else using the domain (or a service you use that isn't set up for it)"),
            ));
        }
    }
    let t = &r.tls;
    if t.reports == 0 {
        out.push(row(HealthStatus::Note, "TLS", "No reports yet. Receivers send them daily to the rua= address of the _smtp._tls record.".into()));
    } else {
        out.push(row(
            if t.failed > 0 { HealthStatus::Warn } else { HealthStatus::Ok },
            "TLS (encrypted delivery to this server)",
            format!("{} reports from {} · {} sessions encrypted, {} failed", t.reports, t.reporters.join(", "), t.successful, t.failed),
        ));
        for f in t.failures.iter().take(3) {
            out.push(row(HealthStatus::Warn, "TLS failure", format!("{} × {} (from {} to {})", f.sessions, f.result, f.sending_ip, f.mx)));
        }
    }
    if !r.unreadable.is_empty() {
        out.push(row(HealthStatus::Note, "Unreadable", format!("{} report mails could not be read; they stay in the mailbox", r.unreadable.len())));
    }
    out
}

/// On Server health: the reports in short, with a link to all of them.
#[component]
fn ReportsCard(r: MailReports, slug: String) -> impl IntoView {
    let status = reports_status(&r);
    view! {
        <section class="card">
            <div class="card-head">
                <h2><span class=dot_class(status)></span>"Reports from other mail servers"</h2>
                <A href=format!("/i/{slug}/health/reports") attr:class="icon-text small">"All reports"</A>
            </div>
            <p class="hint">{format!("What receivers saw of mail from @{} (DMARC) and of their deliveries to this server (TLS), the last {} days.", r.domain, r.days)}</p>
            {rows(summary_rows(&r))}
        </section>
    }
}

fn report_details(rep: &MailReport) -> AnyView {
    if rep.kind == "dmarc" {
        view! {
            <table class="health-table report-rows">
                <tr><th>"Sent from"</th><th>"Messages"</th><th>"DKIM"</th><th>"SPF"</th><th>"Receiver did"</th></tr>
                {rep.dmarc_rows.iter().map(|d| view! {
                    <tr>
                        <td>{d.ip.clone()}{(!d.header_from.is_empty()).then(|| format!(" · {}", d.header_from))}</td>
                        <td>{d.count}</td>
                        <td class=if d.dkim == "pass" { "ok-text" } else { "warning-text" }>{d.dkim.clone()}</td>
                        <td class=if d.spf == "pass" { "ok-text" } else { "warning-text" }>{d.spf.clone()}</td>
                        <td>{if d.disposition == "none" { "delivered".to_string() } else { d.disposition.clone() }}</td>
                    </tr>
                }).collect_view()}
            </table>
        }
        .into_any()
    } else if rep.tls_failures.is_empty() {
        view! { <p class="muted small">"No failures."</p> }.into_any()
    } else {
        view! {
            <table class="health-table report-rows">
                <tr><th>"Failure"</th><th>"Sessions"</th><th>"From"</th><th>"To"</th></tr>
                {rep.tls_failures.iter().map(|f| view! {
                    <tr><td>{f.result.clone()}</td><td>{f.sessions}</td><td>{f.sending_ip.clone()}</td><td>{f.mx.clone()}</td></tr>
                }).collect_view()}
            </table>
        }
        .into_any()
    }
}

/// Server health → Reports: every DMARC and TLS report about the mailbox's
/// domain, and what happens to report mails once read.
#[component]
pub fn ReportsPage() -> impl IntoView {
    let ctx = ctx();
    let params = use_params_map();
    let slug = Memo::new(move |_| params.read().get("inbox").unwrap_or_else(|| "all".into()));
    let data = RwSignal::new(None::<MailReports>);
    let reload = RwSignal::new(0u64);
    Effect::new(move |_| {
        let (s, _) = (slug.get(), reload.get());
        if s == "all" {
            return;
        }
        spawn_local(async move {
            match api::get::<MailReports>(&format!("/inboxes/{}/reports", api::enc(&s))).await {
                Ok(r) => data.set(Some(r)),
                Err(e) => ctx.error(&e),
            }
        });
    });
    let set_after = move |value: String| {
        spawn_local(async move {
            let body = ReportSettingsUpdate { after_read: value };
            match api::put::<_, ActionResult>(&format!("/inboxes/{}/reports/settings", api::enc(&slug.get_untracked())), &body).await {
                Ok(r) => {
                    ctx.toast(r.message, None);
                    reload.update(|n| *n += 1);
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    view! {
        <Title text="Reports — Server health — PoPosta"/>
        <section class="stats-page health-page">
            <div class="mail-controls">
                <div class="toolbar">
                    <A href=move || format!("/i/{}/health", slug.get()) attr:class="icon-text"><i inner_html=icon("back")></i>"Server health"</A>
                    <span class="list-heading">"Reports"</span>
                    {move || data.get().map(|r| view! { <span class="muted">{r.domain}</span> })}
                </div>
            </div>
            <div class="stats-body">
                {move || {
                    let Some(r) = data.get() else { return view! { <div class="empty">"Loading…"</div> }.into_any() };
                    let status = reports_status(&r);
                    let after = r.after_read.clone();
                    view! {
                        <section class="card">
                            <div class="card-head"><h2><span class=dot_class(status)></span>{format!("The last {} days", r.days)}</h2></div>
                            {rows(summary_rows(&r))}
                        </section>
                        <section class="card">
                            <div class="card-head"><h2>"Report mails"</h2></div>
                            <p class="hint">"Mail servers send these reports as mail with an attachment. PoPosta reads them every few minutes, keeps the results here and leaves them out of the statistics."</p>
                            {if r.can_edit {
                                view! {
                                    <label class="check-inline">{format!("Once read, report mails for {}:", r.domain)}
                                        <select on:change=move |ev| set_after(event_target_value(&ev))>
                                            <option value="archive" selected=after == "archive">"Archive"</option>
                                            <option value="delete" selected=after == "delete">"Delete (move to Trash)"</option>
                                        </select>
                                    </label>
                                }.into_any()
                            } else {
                                view! { <p>{if after == "delete" { "Once read, report mails are moved to Trash." } else { "Once read, report mails are archived." }}</p> }.into_any()
                            }}
                            {(!r.unreadable.is_empty()).then(|| view! {
                                <h3>"Couldn't be read (left in the mailbox)"</h3>
                                <ul class="backup-list">{r.unreadable.iter().map(|u| view! { <li class="small">{u.clone()}</li> }).collect_view()}</ul>
                            })}
                        </section>
                        {(!r.dmarc.sources.is_empty()).then(|| view! {
                            <section class="card">
                                <div class="card-head"><h2>"DMARC: who sent mail as @"{r.domain.clone()}</h2></div>
                                <p class="hint">"Addresses that sent mail with this domain in From, as receivers reported them. Failing mail from addresses that aren't yours is someone else using the domain; the DMARC policy tells receivers what to do with it."</p>
                                <table class="health-table">
                                    <tr><th>"Address"</th><th>"Messages"</th><th>"Passed"</th><th></th></tr>
                                    {r.dmarc.sources.iter().take(50).map(|s| view! {
                                        <tr>
                                            <td>{s.ip.clone()}</td>
                                            <td>{s.messages}</td>
                                            <td class=if s.passed == s.messages { "ok-text" } else { "warning-text" }>{pct(s.passed, s.messages)}</td>
                                            <td class="muted small">{if s.ours { "this server" } else { "" }}</td>
                                        </tr>
                                    }).collect_view()}
                                </table>
                            </section>
                        })}
                        <section class="card">
                            <div class="card-head"><h2>"All reports"</h2></div>
                            {if r.reports.is_empty() {
                                view! { <p class="muted">"None yet."</p> }.into_any()
                            } else {
                                view! {
                                    <div class="report-list">
                                        {r.reports.iter().map(|rep| {
                                            let what = if rep.kind == "dmarc" { "DMARC" } else { "TLS" };
                                            let unit = if rep.kind == "dmarc" { "messages" } else { "sessions" };
                                            let summary = format!("{} · {} · {} · {} {unit}, {} failed{}",
                                                util::day_label(rep.ends), what, rep.org, rep.total, rep.failed,
                                                if rep.policy.is_empty() { String::new() } else { format!(" · p={}", rep.policy) });
                                            let flag = if rep.failed > 0 { "warning-text" } else { "" };
                                            view! {
                                                <details class="report-item">
                                                    <summary class=flag>{summary}</summary>
                                                    <p class="muted small">{format!("{} – {} · report {}", util::full_time(rep.begins), util::full_time(rep.ends), rep.report_id)}</p>
                                                    {report_details(rep)}
                                                </details>
                                            }
                                        }).collect_view()}
                                    </div>
                                }.into_any()
                            }}
                        </section>
                    }.into_any()
                }}
            </div>
        </section>
    }
}

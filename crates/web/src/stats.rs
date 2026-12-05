//! A mailbox's statistics page and the health banner every mailbox user sees
//! when something is wrong with the server (disk, DNS, blocklists, queue).

use crate::api;
use crate::state::ctx;
use crate::ui::MailboxChip;
use crate::util::{self, icon};
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_meta::Title;
use leptos_router::components::A;
use leptos_router::hooks::use_params_map;
use poposta_api_types::{ActionResult, HealthNotice, HealthStatus, MailboxHealth, MailboxStats, SenderKindUpdate, WorkHours, WorkHoursUpdate};

/// "45 min", "3 h 20 min", "2 days 4 h".
pub fn duration(secs: i64) -> String {
    let m = secs.max(0) / 60;
    if m < 1 {
        "under a minute".into()
    } else if m < 60 {
        format!("{m} min")
    } else if m < 24 * 60 {
        let (h, r) = (m / 60, m % 60);
        if r == 0 { format!("{h} h") } else { format!("{h} h {r} min") }
    } else {
        let (d, h) = (m / (24 * 60), (m / 60) % 24);
        let days = if d == 1 { "1 day".to_string() } else { format!("{d} days") };
        if h == 0 { days } else { format!("{days} {h} h") }
    }
}

/// Working time: hours and minutes, never days ("26 h 10 min").
pub fn work_duration(secs: i64) -> String {
    let m = secs.max(0) / 60;
    match (m / 60, m % 60) {
        (0, 0) => "under a minute".into(),
        (0, r) => format!("{r} min"),
        (h, 0) => format!("{h} h"),
        (h, r) => format!("{h} h {r} min"),
    }
}

fn plural(n: i64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Problems that stop mail from working, for everyone (they can't fix them,
/// but they can call the admin). Checked on load and every 5 minutes.
#[component]
pub fn HealthBanner() -> impl IntoView {
    let ctx = ctx();
    let notices = RwSignal::new(Vec::<HealthNotice>::new());
    let hidden = RwSignal::new(false);
    let load = move || {
        spawn_local(async move {
            if let Ok(n) = api::get::<Vec<HealthNotice>>("/health").await {
                notices.set(n);
            }
        });
    };
    // Effects run only in the browser.
    Effect::new(move |_| {
        load();
        if let Ok(h) = set_interval_with_handle(load, std::time::Duration::from_secs(5 * 60)) {
            on_cleanup(move || h.clear());
        }
    });
    let is_admin = move || ctx.me.with(|m| m.as_ref().map(|m| m.is_admin).unwrap_or(false));
    view! {
        <Show when=move || !notices.with(|n| n.is_empty()) && !hidden.get()>
            {move || {
                let list = notices.get();
                let fail = list.iter().any(|n| n.status == HealthStatus::Fail);
                let details = list.iter().map(|n| n.details.clone()).collect::<Vec<_>>().join("\n");
                view! {
                    <div class="health-banner" class:fail=fail role="alert">
                        <i inner_html=icon("alert")></i>
                        <div class="health-text">
                            <strong>{if fail { "Mail is not working properly" } else { "The mail server needs attention" }}</strong>
                            <ul>{list.iter().map(|n| view! { <li>{n.message.clone()}</li> }).collect_view()}</ul>
                        </div>
                        <div class="health-actions">
                            <button class="icon-text" on:click=move |_| { crate::ui::copy_text(&details); ctx.toast("Details copied: send them to your administrator", None); }>
                                <i inner_html=icon("copy")></i>"Copy details for the admin"
                            </button>
                            <Show when=is_admin>
                                <A href="/admin/diagnostics" attr:class="icon-text">"Diagnostics"</A>
                            </Show>
                            <button class="icon" aria-label="Hide until the next page load" data-tip="Hide for now" on:click=move |_| hidden.set(true)>
                                <i inner_html=icon("close")></i>
                            </button>
                        </div>
                    </div>
                }
            }}
        </Show>
    }
}

#[component]
pub fn StatsPage() -> impl IntoView {
    let ctx = ctx();
    let params = use_params_map();
    let slug = Memo::new(move |_| params.read().get("inbox").unwrap_or_else(|| "all".into()));
    let current = Memo::new(move |_| ctx.inbox(&slug.get()));
    let period = RwSignal::new("week".to_string());
    let stats = RwSignal::new(None::<MailboxStats>);
    let reload = RwSignal::new(0u64);
    Effect::new(move |_| {
        let (s, p, _) = (slug.get(), period.get(), reload.get());
        if s == "all" {
            return;
        }
        spawn_local(async move {
            match api::get::<MailboxStats>(&format!("/inboxes/{}/stats?period={p}", api::enc(&s))).await {
                Ok(st) => stats.set(Some(st)),
                Err(e) => ctx.error(&e),
            }
        });
    });
    let correct = move |sender: String, kind: &'static str| {
        let s = slug.get_untracked();
        spawn_local(async move {
            match api::put::<_, ActionResult>(&format!("/inboxes/{}/sender-kinds", api::enc(&s)), &SenderKindUpdate { sender, kind: kind.into() }).await {
                Ok(r) => {
                    ctx.toast(r.message, None);
                    reload.update(|n| *n += 1);
                    ctx.refresh_me();
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    let seg = move |value: &'static str, label: &'static str| {
        view! { <button class:on=move || period.get() == value on:click=move |_| period.set(value.into())>{label}</button> }
    };

    view! {
        <Title text="Statistics — PoPosta"/>
        <section class="stats-page">
            <div class="mail-controls">
                <div class="toolbar">
                    {move || current.get().map(|i| view! { <span class="list-scope"><MailboxChip inbox=i/></span> })}
                    <span class="list-heading">"Statistics"</span>
                </div>
                <div class="toolbar">
                    <div class="segmented" role="group" aria-label="Period">{seg("week", "Last 7 days")}{seg("month", "Last 30 days")}</div>
                </div>
            </div>
            <div class="stats-body">
                {move || {
                    if slug.get() == "all" {
                        return view! { <div class="empty">"Open a mailbox to see its statistics."</div> }.into_any();
                    }
                    let Some(st) = stats.get() else { return view! { <div class="empty">"Loading…"</div> }.into_any() };
                    let s = slug.get();
                    view! {
                        <div class="stat-tiles">
                            <A href=format!("/i/{s}/waiting") attr:class="stat-tile link">
                                <span class="stat-label">"Waiting for reply now"</span>
                                <span class="stat-value">{st.waiting_total}</span>
                                <span class="stat-sub">{
                                    if st.waiting_total == 0 { "Nothing waiting".to_string() }
                                    else { format!("{} over a day, {} over 3 days", st.waiting_over_day, st.waiting_over_3_days) }
                                }</span>
                            </A>
                            {if st.work_hours_set {
                                view! {
                                    <div class="stat-tile">
                                        <span class="stat-label">"Median response time, working hours"</span>
                                        <span class="stat-value">{st.median_response_team_work_secs.map(work_duration).unwrap_or_else(|| "—".into())}</span>
                                        <span class="stat-sub">{format!("Team, {} · You: {}",
                                            plural(st.answered_team, "answer", "answers"),
                                            st.median_response_mine_work_secs.map(work_duration).unwrap_or_else(|| "no answers".into()))}</span>
                                        <span class="stat-sub muted-sub">{format!("Wall clock: {}", st.median_response_team_secs.map(duration).unwrap_or_else(|| "—".into()))}</span>
                                    </div>
                                }.into_any()
                            } else {
                                view! {
                                    <div class="stat-tile">
                                        <span class="stat-label">"Median response time"</span>
                                        <span class="stat-value">{st.median_response_team_secs.map(duration).unwrap_or_else(|| "—".into())}</span>
                                        <span class="stat-sub">{format!("Team, {} · You: {}",
                                            plural(st.answered_team, "answer", "answers"),
                                            st.median_response_mine_secs.map(duration).unwrap_or_else(|| "no answers".into()))}</span>
                                        <span class="stat-sub muted-sub">"Wall clock: working hours are not set"</span>
                                    </div>
                                }.into_any()
                            }}
                            <div class="stat-tile">
                                <span class="stat-label">"Sent"</span>
                                <span class="stat-value">{st.replies_team}</span>
                                <span class="stat-sub">{format!("By the team · {} by you", st.replies_mine)}</span>
                            </div>
                            <div class="stat-tile">
                                <span class="stat-label">"Received from people"</span>
                                <span class="stat-value">{st.received_human}</span>
                                <span class="stat-sub">{format!("+ {} automatic{}", st.received_automatic,
                                    if st.received_bounces > 0 { format!(", {} bounced", st.received_bounces) } else { String::new() })}</span>
                            </div>
                        </div>
                        <DailyChart st=st.clone()/>
                        {let work = st.work_hours_set; st.people.clone().map(move |people| view! {
                            <section class="card">
                                <div class="card-head"><h2>"By person"</h2><span class="muted small">"Only PoPosta admins see this"</span></div>
                                {if people.is_empty() {
                                    view! { <p class="muted">"Nobody sent mail from PoPosta in this period."</p> }.into_any()
                                } else {
                                    view! {
                                        <table class="stats-table">
                                            <thead><tr><th>"Person"</th><th class="num">"Sent"</th>
                                                {work.then(|| view! { <th class="num">"Median, working hours"</th> })}
                                                <th class="num">"Median, wall clock"</th></tr></thead>
                                            <tbody>{people.into_iter().map(|p| view! {
                                                <tr><td>{p.person.name.clone()}</td><td class="num">{p.replies}</td>
                                                {work.then(|| view! { <td class="num">{p.median_work_secs.map(work_duration).unwrap_or_else(|| "—".into())}</td> })}
                                                <td class="num">{p.median_response_secs.map(duration).unwrap_or_else(|| "—".into())}</td></tr>
                                            }).collect_view()}</tbody>
                                        </table>
                                    }.into_any()
                                }}
                            </section>
                        })}
                        <section class="card">
                            <div class="card-head">
                                <h2>"Waiting for reply"</h2>
                                <A href=format!("/i/{s}/waiting") attr:class="icon-text">"Open the list"</A>
                            </div>
                            <p class="muted small">"The last message came from a person and nobody has answered yet. Archive a conversation when it is done; a plain “thank you” does not count."</p>
                            {if st.waiting.is_empty() {
                                view! { <p class="muted">"Nothing is waiting."</p> }.into_any()
                            } else {
                                let can = st.can_correct;
                                view! {
                                    <ul class="waiting-list">{st.waiting.clone().into_iter().map(|w| {
                                        let sender = w.from_email.clone();
                                        let who = if w.from_name.is_empty() { w.from_email.clone() } else { w.from_name.clone() };
                                        view! {
                                            <li>
                                                <A href=format!("/i/{s}/t/{}", w.thread_id) attr:class="waiting-row">
                                                    <span class="waiting-who">{who}</span>
                                                    <span class="waiting-subject">{w.subject.clone()}</span>
                                                    <span class="waiting-age">{duration((util::now_ms() - w.since) / 1000)}</span>
                                                </A>
                                                <Show when=move || can>
                                                    <button class="link small" title="Mail from this address needs no answer: count it as automatic"
                                                        on:click={ let sender = sender.clone(); move |_| correct(sender.clone(), "auto") }>"Automatic"</button>
                                                </Show>
                                            </li>
                                        }
                                    }).collect_view()}</ul>
                                }.into_any()
                            }}
                        </section>
                        <section class="card">
                            <div class="card-head"><h2>"Most automatic mail came from"</h2></div>
                            <p class="muted small">"Notifications, newsletters, receipts and other mail that needs no answer. If a person is listed here by mistake, mark them as a person."</p>
                            {if st.top_automatic.is_empty() {
                                view! { <p class="muted">"No automatic mail in this period."</p> }.into_any()
                            } else {
                                let can = st.can_correct;
                                view! {
                                    <table class="stats-table">
                                        <tbody>{st.top_automatic.clone().into_iter().map(|t| {
                                            let sender = t.email.clone();
                                            view! {
                                                <tr>
                                                    <td>{if t.name.is_empty() { t.email.clone() } else { format!("{} <{}>", t.name, t.email) }}</td>
                                                    <td class="num">{t.count}</td>
                                                    <td class="num"><Show when=move || can>
                                                        <button class="link small" on:click={ let sender = sender.clone(); move |_| correct(sender.clone(), "human") }>"It's a person"</button>
                                                    </Show></td>
                                                </tr>
                                            }
                                        }).collect_view()}</tbody>
                                    </table>
                                }.into_any()
                            }}
                        </section>
                        <WorkHoursCard slug=s.clone() on_saved=move || reload.update(|n| *n += 1)/>
                        <StatsHelp/>
                        <MailboxHealthCard slug=s.clone()/>
                    }.into_any()
                }}
            </div>
        </section>
    }
}

/// How the numbers are counted, working hours and days in particular.
#[component]
fn StatsHelp() -> impl IntoView {
    view! {
        <details class="card stats-help" id="stats-help">
            <summary><i inner_html=icon("help")></i>"How are response times and working days counted?"</summary>
            <div class="help-body">
                <h3>"Response time"</h3>
                <p>"Runs from a person's message to the team's next reply in the same conversation. The tiles show the "<b>"median"</b>": half of the answers were faster, half slower, so one very late reply doesn't distort it. Automatic mail (notifications, newsletters, receipts) and bounces are left out."</p>
                <h3>"Wall-clock time"</h3>
                <p>"Every hour counts: nights, weekends and holidays too. It is what the sender experiences."</p>
                <h3>"Working-hours time"</h3>
                <p>"Only the time inside the mailbox's working hours, on working days, counts. It shows how quickly the team answers while it is at work."</p>
                <ul>
                    <li>"A message that arrives Friday at 16:30 and is answered Monday at 09:30 took "<b>"1 h"</b>" of working time (30 min on Friday, 30 min on Monday), but 2 days 17 h on the wall clock (working hours 09:00–17:00)."</li>
                    <li>"Mail that arrives in the evening, at the weekend or on a holiday starts counting when the next working day begins. If it is answered before then, it counts as answered at once."</li>
                    <li>"Times are counted in the mailbox's time zone, daylight saving time included."</li>
                </ul>
                <h3>"Working days"</h3>
                <ul>
                    <li>"The days ticked in the working hours (for example Monday to Friday),"</li>
                    <li>"minus the national public holidays of the chosen country (taken from the public calendar at date.nager.at; regional holidays are not included),"</li>
                    <li>"minus the extra days off (company holidays, bridge days),"</li>
                    <li>"plus the extra working days, for example a Saturday that is worked in place of a bridge day. They have the same hours as other working days."</li>
                </ul>
                <p class="muted small">"Without working hours only wall-clock time is shown. A Manager of the mailbox sets them in the Working hours card above."</p>
                <h3>"Waiting for reply"</h3>
                <p>"Conversations in the Inbox whose last message came from a person and has no answer yet. Archiving a conversation marks it done. Short closing messages (\"thank you\", \"ok, got it\") and automatic mail don't count as waiting. “Over a day” and “over 3 days” are wall-clock time."</p>
                <h3>"Who answered"</h3>
                <p>"Replies sent through PoPosta count for the person who sent them. Replies sent from other mail programs count for the team but not for a person."</p>
            </div>
        </details>
    }
}

/// The server's health as it affects this mailbox, for everyone using it:
/// a green dot when all is well, so users notice first when it is not.
#[component]
fn MailboxHealthCard(slug: String) -> impl IntoView {
    let health = RwSignal::new(None::<MailboxHealth>);
    let s2 = slug.clone();
    let load = move || {
        let s = s2.clone();
        spawn_local(async move {
            if let Ok(h) = api::get::<MailboxHealth>(&format!("/inboxes/{}/health", api::enc(&s))).await {
                health.set(Some(h));
            }
        });
    };
    Effect::new({
        let load = load.clone();
        move |_| {
            load();
            if let Ok(h) = set_interval_with_handle(load.clone(), std::time::Duration::from_secs(5 * 60)) {
                on_cleanup(move || h.clear());
            }
        }
    });
    let ctx = ctx();
    let is_admin = move || ctx.me.with(|m| m.as_ref().map(|m| m.is_admin).unwrap_or(false));
    view! {
        <section class="card mailbox-health">
            {move || health.get().map(|h| {
                let (text, class) = match h.status {
                    HealthStatus::Fail => ("Mail is not working properly: please tell your administrator", "fail"),
                    HealthStatus::Warn => ("Something needs attention: please tell your administrator", "warn"),
                    _ => ("The mail server is healthy", "ok"),
                };
                view! {
                    <div class="card-head">
                        <h2><span class=format!("status-dot {class}")></span>"Server health"</h2>
                        <Show when=is_admin><A href="/admin/diagnostics" attr:class="link small">"Diagnostics"</A></Show>
                    </div>
                    <p class=format!("health-summary {class}")>{text}</p>
                    {if h.items.is_empty() {
                        view! { <p class="muted">"The first checks run a few minutes after the server starts."</p> }.into_any()
                    } else {
                        view! {
                            <ul class="health-items">{h.items.into_iter().map(|i| view! {
                                <li>
                                    <span class=format!("status-dot {}", match i.status { HealthStatus::Fail => "fail", HealthStatus::Warn => "warn", _ => "ok" })></span>
                                    <span class="health-title">{i.title}</span>
                                    <span class="health-detail">{i.detail}</span>
                                </li>
                            }).collect_view()}</ul>
                        }.into_any()
                    }}
                    {h.checked_at.map(|t| view! { <p class="muted small">{format!("Checked {} · the server checks itself every 15 minutes, DNS and blocklists every hour", util::full_time(t))}</p> })}
                }
            })}
        </section>
    }
}

/// A small coloured dot for the mailbox's server health (green, amber, red),
/// refreshed every 5 minutes. Shown next to Statistics in the menu.
#[component]
pub fn HealthDot(slug: Memo<String>) -> impl IntoView {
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
                status.set(if h.items.is_empty() { None } else { Some(h.status) });
            }
        });
    });
    move || status.get().map(|st| {
        let (class, label) = match st {
            HealthStatus::Fail => ("status-dot fail", "Server health: problem"),
            HealthStatus::Warn => ("status-dot warn", "Server health: needs attention"),
            _ => ("status-dot ok", "Server health: OK"),
        };
        view! { <span class=class role="img" aria-label=label data-tip=label></span> }
    })
}

/// Mail received per day: from people (accent) and automatic (gray), stacked.
#[component]
fn DailyChart(st: MailboxStats) -> impl IntoView {
    let max = st.daily.iter().map(|d| d.human + d.automatic).max().unwrap_or(0).max(1);
    let total_h: i64 = st.daily.iter().map(|d| d.human).sum();
    let total_a: i64 = st.daily.iter().map(|d| d.automatic).sum();
    let n = st.daily.len();
    view! {
        <section class="card">
            <div class="card-head">
                <h2>"Mail received per day"</h2>
                <div class="chart-legend">
                    <span><i class="swatch human"></i>{format!("From people ({total_h})")}</span>
                    <span><i class="swatch auto"></i>{format!("Automatic ({total_a})")}</span>
                </div>
            </div>
            <div class="day-chart" style=format!("--days: {n}") role="img"
                aria-label=format!("{total_h} from people and {total_a} automatic messages over {n} days")>
                {st.daily.iter().enumerate().map(|(i, d)| {
                    let h = d.human as f64 * 100.0 / max as f64;
                    let a = d.automatic as f64 * 100.0 / max as f64;
                    let tip = format!("{}: {} from people, {} automatic", d.day, d.human, d.automatic);
                    // Day labels: every day for a week, about weekly for a month.
                    let show = n <= 8 || i % 7 == (n - 1) % 7;
                    let label = d.day.get(5..).unwrap_or("").replace('-', ".");
                    view! {
                        <div class="day" title=tip>
                            <div class="bars">
                                {(d.automatic > 0).then(|| view! { <span class="bar auto" style=format!("height: {a}%")></span> })}
                                {(d.human > 0).then(|| view! { <span class="bar human" style=format!("height: {h}%")></span> })}
                            </div>
                            <span class="day-label">{if show { label } else { String::new() }}</span>
                        </div>
                    }
                }).collect_view()}
            </div>
        </section>
    }
}

/// The browser's time zone, e.g. Europe/Budapest.
fn browser_timezone() -> String {
    #[cfg(feature = "hydrate")]
    {
        let f = js_sys::Intl::DateTimeFormat::new(&js_sys::Array::new(), &js_sys::Object::new());
        if let Ok(v) = js_sys::Reflect::get(&f.resolved_options(), &"timeZone".into()) {
            if let Some(s) = v.as_string() {
                return s;
            }
        }
    }
    String::new()
}

const ZONES: &[&str] = &[
    "Europe/Budapest", "Europe/Vienna", "Europe/Berlin", "Europe/Bratislava", "Europe/Prague", "Europe/Warsaw",
    "Europe/Bucharest", "Europe/Belgrade", "Europe/Zagreb", "Europe/Ljubljana", "Europe/London", "Europe/Paris",
    "Europe/Amsterdam", "Europe/Madrid", "Europe/Rome", "America/New_York", "America/Chicago", "America/Los_Angeles", "UTC",
];
const COUNTRIES: &[(&str, &str)] = &[
    ("HU", "Hungary"), ("AT", "Austria"), ("DE", "Germany"), ("SK", "Slovakia"), ("CZ", "Czechia"), ("PL", "Poland"),
    ("RO", "Romania"), ("RS", "Serbia"), ("HR", "Croatia"), ("SI", "Slovenia"), ("GB", "United Kingdom"), ("IE", "Ireland"),
    ("FR", "France"), ("NL", "Netherlands"), ("BE", "Belgium"), ("ES", "Spain"), ("IT", "Italy"), ("CH", "Switzerland"),
    ("US", "United States"), ("CA", "Canada"),
];
const DAY_NAMES: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/// Working hours of the mailbox: shown to everyone, changed by Managers.
#[component]
fn WorkHoursCard(slug: String, on_saved: impl Fn() + Clone + Send + Sync + 'static) -> impl IntoView {
    let ctx = ctx();
    let info = RwSignal::new(None::<WorkHours>);
    let editing = RwSignal::new(false);
    let reload = RwSignal::new(0u64);
    let busy = RwSignal::new(false);
    let (tz, days, start, end, country, off, extra) = (
        RwSignal::new(String::new()),
        RwSignal::new(vec![1u8, 2, 3, 4, 5]),
        RwSignal::new("09:00".to_string()),
        RwSignal::new("17:00".to_string()),
        RwSignal::new(String::new()),
        RwSignal::new(String::new()),
        RwSignal::new(String::new()),
    );
    let slug_load = slug.clone();
    Effect::new(move |_| {
        let _ = reload.get();
        let s = slug_load.clone();
        spawn_local(async move {
            match api::get::<WorkHours>(&format!("/inboxes/{}/work-hours", api::enc(&s))).await {
                Ok(w) => info.set(Some(w)),
                Err(e) => ctx.error(&e),
            }
        });
    });
    let open_editor = move |_| {
        let Some(w) = info.get_untracked() else { return };
        tz.set(if w.timezone.is_empty() { browser_timezone() } else { w.timezone.clone() });
        days.set(w.days.clone());
        start.set(w.start.clone());
        end.set(w.end.clone());
        country.set(w.holiday_country.clone().unwrap_or_else(|| if w.configured { String::new() } else { "HU".into() }));
        off.set(w.extra_days_off.join("\n"));
        extra.set(w.extra_work_days.join("\n"));
        editing.set(true);
    };
    let lines = |s: String| s.split(|c: char| c == '\n' || c == ',' || c == ' ').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect::<Vec<_>>();
    let save = {
        let slug = slug.clone();
        let on_saved = on_saved.clone();
        move |enabled: bool| {
            let body = WorkHoursUpdate {
                enabled,
                timezone: tz.get_untracked(),
                days: days.get_untracked(),
                start: start.get_untracked(),
                end: end.get_untracked(),
                holiday_country: Some(country.get_untracked()).filter(|c| !c.trim().is_empty()),
                extra_days_off: lines(off.get_untracked()),
                extra_work_days: lines(extra.get_untracked()),
            };
            let s = slug.clone();
            let on_saved = on_saved.clone();
            busy.set(true);
            spawn_local(async move {
                let r = api::put::<_, ActionResult>(&format!("/inboxes/{}/work-hours", api::enc(&s)), &body).await;
                busy.set(false);
                match r {
                    Ok(r) => {
                        ctx.toast(r.message, None);
                        editing.set(false);
                        reload.update(|n| *n += 1);
                        on_saved();
                    }
                    Err(e) => ctx.error(&e),
                }
            });
        }
    };
    let save_on = save.clone();
    let summary = move |w: &WorkHours| -> String {
        let names: Vec<&str> = w.days.iter().filter_map(|d| DAY_NAMES.get((*d as usize).saturating_sub(1)).copied()).collect();
        let holidays = match &w.holiday_country {
            Some(c) => format!(", public holidays of {}", COUNTRIES.iter().find(|x| x.0 == c).map(|x| x.1).unwrap_or(c)),
            None => ", no public holidays".into(),
        };
        format!("{} {}–{} ({}){holidays}", names.join(", "), w.start, w.end, w.timezone)
    };
    view! {
        <section class="card">
            <div class="card-head">
                <h2>"Working hours"</h2>
                {move || info.get().filter(|w| w.can_edit).map(|w| (!editing.get()).then(|| view! {
                    <button class="icon-text" on:click=open_editor><i inner_html=icon("pen")></i>{if w.configured { "Change" } else { "Set working hours" }}</button>
                }))}
            </div>
            {move || info.get().map(|w| {
                if editing.get() {
                    return view! {
                        <div class="work-form">
                            <div class="work-days" role="group" aria-label="Working days">
                                {(1u8..=7).map(|d| view! {
                                    <label class="check-inline">
                                        <input type="checkbox" prop:checked=move || days.with(|x| x.contains(&d))
                                            on:change=move |ev| { let on = event_target_checked(&ev); days.update(|x| { x.retain(|y| *y != d); if on { x.push(d); x.sort(); } }); }/>
                                        {DAY_NAMES[(d - 1) as usize]}
                                    </label>
                                }).collect_view()}
                            </div>
                            <div class="work-row">
                                <label>"From"<input type="time" prop:value=move || start.get() on:input=move |ev| start.set(event_target_value(&ev))/></label>
                                <label>"To"<input type="time" prop:value=move || end.get() on:input=move |ev| end.set(event_target_value(&ev))/></label>
                                <label class="grow">"Time zone"<input list="work-zones" prop:value=move || tz.get() on:input=move |ev| tz.set(event_target_value(&ev)) placeholder="Europe/Budapest"/></label>
                                <datalist id="work-zones">{ZONES.iter().map(|z| view! { <option value=*z></option> }).collect_view()}</datalist>
                            </div>
                            <div class="work-row">
                                <label class="grow">"Public holidays of"
                                    <select prop:value=move || country.get() on:change=move |ev| country.set(event_target_value(&ev))>
                                        <option value="">"None"</option>
                                        {COUNTRIES.iter().map(|(c, n)| view! { <option value=*c>{format!("{n} ({c})")}</option> }).collect_view()}
                                    </select>
                                </label>
                            </div>
                            <div class="work-row">
                                <label class="grow">"Extra days off" <small class="muted">"company holidays, bridge days; one date per line, e.g. 2026-12-24"</small>
                                    <textarea rows="3" prop:value=move || off.get() on:input=move |ev| off.set(event_target_value(&ev))></textarea></label>
                                <label class="grow">"Extra working days" <small class="muted">"e.g. a Saturday that is a working day"</small>
                                    <textarea rows="3" prop:value=move || extra.get() on:input=move |ev| extra.set(event_target_value(&ev))></textarea></label>
                            </div>
                            <div class="work-actions">
                                <button class="primary" disabled=move || busy.get() on:click={ let save = save_on.clone(); move |_| save(true) }>"Save"</button>
                                <button on:click=move |_| editing.set(false)>"Cancel"</button>
                                {w.configured.then(|| { let save = save.clone(); view! {
                                    <button class="link" on:click=move |_| save(false)>"Turn off (wall-clock time only)"</button>
                                } })}
                            </div>
                        </div>
                    }.into_any();
                }
                if !w.configured {
                    return view! { <p class="muted">"Not set: response times count every hour, nights and weekends included."
                        {(!w.can_edit).then_some(" A Manager of this mailbox can set them.")}</p> }.into_any();
                }
                view! {
                    <p>{summary(&w)}</p>
                    {w.holiday_error.clone().map(|e| view! { <p class="warning-text">{e}</p> })}
                    {(!w.upcoming_holidays.is_empty()).then(|| view! {
                        <p class="muted small">"Next days off:"</p>
                        <ul class="chips">{w.upcoming_holidays.iter().map(|h| view! {
                            <li class="chip" title=h.name.clone()>{format!("{} · {}", h.day, h.name)}</li>
                        }).collect_view()}</ul>
                    })}
                }.into_any()
            })}
        </section>
    }
}

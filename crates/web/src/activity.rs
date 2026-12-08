//! The live action log of the mailbox you are in: mail coming in, mail
//! going out (with how long the customer waited), and what colleagues and
//! bots did to conversations. Sign-ins and personal read state are left out.

use crate::api;
use crate::state::ctx;
use crate::util::{self, icon};
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::components::A;
use poposta_api_types::{ActivityItem, InboxInfo};

#[component]
pub fn ActivityPanel(slug: Memo<String>, current: Memo<Option<InboxInfo>>) -> impl IntoView {
    let ctx = ctx();
    let items = RwSignal::new(None::<Vec<ActivityItem>>);
    let failed = RwSignal::new(false);
    // Ticks once a minute so "5 min ago" stays true and colleagues' actions
    // that did not change any mail still show up.
    let tick = RwSignal::new(0u64);
    #[cfg(feature = "hydrate")]
    {
        let timer = gloo_timers::callback::Interval::new(60_000, move || tick.update(|t| *t += 1));
        let timer = StoredValue::new_local(Some(timer));
        on_cleanup(move || timer.update_value(|t| drop(t.take())));
    }
    // Sent mail (replies and new messages) by default; "Everything" adds
    // incoming mail and the team's other actions. Remembered in this browser.
    let replies_only = RwSignal::new(true);
    Effect::new(move |_| {
        if util::get_pref("activity_filter").as_deref() == Some("all") {
            replies_only.set(false);
        }
    });
    let set_filter = move |replies: bool| {
        replies_only.set(replies);
        util::set_pref("activity_filter", if replies { "sent" } else { "all" });
    };
    let seq = StoredValue::new(0u64);
    Effect::new(move |_| {
        let replies = replies_only.get();
        let s = slug.get();
        let _ = ctx.mail_version.get();
        let _ = tick.get();
        if s == "all" {
            items.set(Some(vec![]));
            return;
        }
        seq.update_value(|n| *n += 1);
        let mine = seq.get_value();
        spawn_local(async move {
            let filter = if replies { "&sent=true" } else { "" };
            let res = api::get::<Vec<ActivityItem>>(&format!("/inboxes/{}/activity?limit=50{filter}", api::enc(&s))).await;
            if seq.get_value() != mine {
                return;
            }
            match res {
                Ok(v) => {
                    failed.set(false);
                    items.set(Some(v));
                }
                Err(_) => failed.set(true),
            }
        });
    });
    let close = move |_| {
        ctx.activity_open.set(false);
        util::set_pref("activity", "0");
    };
    view! {
        <aside class="activity-panel" aria-label="Mailbox activity">
            <header class="activity-head">
                <i inner_html=icon("activity")></i>
                <div>
                    <h2>"Activity"</h2>
                    <small>{move || current.get().map(|c| c.address).unwrap_or_else(|| "All inboxes".into())}</small>
                </div>
                <button class="icon" aria-label="Close activity" title="Close" on:click=close><i inner_html=icon("close")></i></button>
            </header>
            <div class="activity-filter" role="group" aria-label="Show">
                <button type="button" class:active=move || replies_only.get() aria-pressed=move || replies_only.get().to_string()
                    title="Mail the team sent: replies and new messages" on:click=move |_| set_filter(true)>"Sent"</button>
                <button type="button" class:active=move || !replies_only.get() aria-pressed=move || (!replies_only.get()).to_string()
                    title="Incoming mail, sent mail and everything the team did" on:click=move |_| set_filter(false)>"Everything"</button>
            </div>
            <div class="activity-list">
                {move || {
                    if slug.get() == "all" {
                        return view! { <p class="activity-empty">"Open a mailbox to see what is happening in it."</p> }.into_any();
                    }
                    match items.get() {
                        None if failed.get() => view! { <p class="activity-empty">"Could not load the activity."</p> }.into_any(),
                        None => view! { <p class="activity-empty">"Loading…"</p> }.into_any(),
                        Some(v) if v.is_empty() && replies_only.get() => view! { <p class="activity-empty">"Nothing sent from this mailbox yet."</p> }.into_any(),
                        Some(v) if v.is_empty() => view! { <p class="activity-empty">"Nothing has happened here yet."</p> }.into_any(),
                        Some(v) => {
                            let s = slug.get_untracked();
                            v.into_iter().map(|it| view! { <Entry it slug=s.clone()/> }).collect_view().into_any()
                        }
                    }
                }}
            </div>
        </aside>
    }
}

#[component]
fn Entry(it: ActivityItem, slug: String) -> impl IntoView {
    let href = it.thread_id.as_ref().map(|t| format!("/i/{slug}/t/{t}"));
    let when = ago(it.at);
    let full = util::full_time(it.at);
    let (kind_icon, kind_class) = match it.kind.as_str() {
        "received" => ("mail", "in"),
        "sent" => ("send", "out"),
        _ => ("activity", "act"),
    };
    // Who did it: the colleague's picture, a robot for bots; incoming mail
    // has only the mail icon.
    let who_mark = match (&it.actor, it.actor_is_bot) {
        (_, true) => view! { <span class="activity-bot" title=it.actor.as_ref().map(|a| a.name.clone()).unwrap_or_else(|| "Bot".into())><i inner_html=icon("bot")></i></span> }.into_any(),
        (Some(p), false) => view! { <crate::ui::Avatar person=p.clone() class="mini"/> }.into_any(),
        (None, false) => ().into_any(),
    };
    let line = match it.kind.as_str() {
        "received" => format!("{}: {}", it.who, subject(&it.subject)),
        "sent" => format!("To {}: {}", if it.who.is_empty() { "—" } else { &it.who }, subject(&it.subject)),
        _ => {
            let by = it.actor.as_ref().map(|a| first_name(&a.name)).unwrap_or_default();
            let what = if by.is_empty() { it.text.clone() } else { format!("{by} · {}", it.text) };
            if it.subject.is_empty() { what } else { format!("{what} — {}", subject(&it.subject)) }
        }
    };
    let detail = match it.kind.as_str() {
        "sent" => it.response_minutes.map(|m| format!("Response time: {}", duration(m))),
        _ => (!it.preview.trim().is_empty()).then(|| it.preview.clone()),
    };
    let sender = (it.kind == "sent").then(|| it.actor.as_ref().map(|a| first_name(&a.name))).flatten();
    let body = view! {
        <span class=format!("activity-kind {kind_class}")><i inner_html=icon(kind_icon)></i></span>
        {who_mark}
        <span class="activity-text">
            <span class="activity-line">{line}</span>
            {detail.map(|d| view! { <small class="activity-detail" class:response=it.kind == "sent">{d}</small> })}
            {sender.map(|s| view! { <small class="activity-by">{format!("by {s}")}</small> })}
        </span>
        <time title=full>{when}</time>
    };
    match href {
        Some(h) => view! { <A href=h attr:class="activity-item">{body}</A> }.into_any(),
        None => view! { <div class="activity-item">{body}</div> }.into_any(),
    }
}

fn subject(s: &str) -> String {
    if s.trim().is_empty() { "(no subject)".into() } else { s.to_string() }
}

fn first_name(name: &str) -> String {
    name.split_whitespace().next().unwrap_or(name).to_string()
}

/// "23 minutes", "2 hours 5 minutes", "3 days".
fn duration(min: i64) -> String {
    let plural = |n: i64, w: &str| if n == 1 { format!("1 {w}") } else { format!("{n} {w}s") };
    match min {
        m if m < 1 => "under a minute".into(),
        m if m < 60 => plural(m, "minute"),
        m if m < 24 * 60 => {
            let (h, r) = (m / 60, m % 60);
            if r == 0 { plural(h, "hour") } else { format!("{} {}", plural(h, "hour"), plural(r, "minute")) }
        }
        m => {
            let (d, h) = (m / 1440, (m % 1440) / 60);
            if h == 0 { plural(d, "day") } else { format!("{} {}", plural(d, "day"), plural(h, "hour")) }
        }
    }
}

/// "now", "5 min", "3 h", then the list date.
fn ago(ms: i64) -> String {
    let now = util::now_ms();
    if now == 0 {
        return String::new();
    }
    let min = (now - ms) / 60_000;
    match min {
        m if m < 1 => "now".into(),
        m if m < 60 => format!("{m} min"),
        m if m < 12 * 60 => format!("{} h", m / 60),
        _ => util::list_time(ms),
    }
}

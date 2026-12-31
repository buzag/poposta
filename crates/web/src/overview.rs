//! Overview of all inboxes: per mailbox what is for me, what nobody has
//! taken and what colleagues are handling (the rules: server overview.rs).

use crate::api;
use crate::state::{ctx, OverviewSpot, Undo};
use crate::ui::{Avatar, MailboxMark};
use crate::util::{self, icon};
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_meta::Title;
use leptos_router::components::A;
use leptos_router::hooks::{use_location, use_navigate};
use poposta_api_types::*;
use std::collections::HashSet;

pub const PATH: &str = "/i/all/overview";
/// Rows per mailbox until "Show all".
const FEW: usize = 4;
/// Live changes reload at most this often: a colleague's draft is saved
/// every 2 seconds while they type.
const RELOAD_MS: i64 = 3_000;

const FILTERS: [(Option<OverviewStatus>, &str); 4] = [
    (None, "Everything"),
    (Some(OverviewStatus::Mine), "For you"),
    (Some(OverviewStatus::Free), "Nobody on it"),
    (Some(OverviewStatus::Team), "Colleagues"),
];

fn count(b: &OverviewInbox, f: Option<OverviewStatus>) -> i64 {
    f.map(|s| b.count(s)).unwrap_or_else(|| b.total())
}

/// The rows of a mailbox on the screen; `latest` is the server's order.
fn visible(b: &OverviewInbox, f: Option<OverviewStatus>, all: bool, latest: &Option<Overview>) -> Vec<OverviewItem> {
    let ranked = latest.iter().flat_map(|o| &o.inboxes).find(|r| r.inbox_id == b.inbox_id);
    b.rows(f, (!all).then_some(FEW), ranked).into_iter().cloned().collect()
}

/// "20m", "5h", "3d".
fn age(ms: i64) -> String {
    let m = (ms / 60_000).max(0);
    match m {
        0 => "now".into(),
        1..60 => format!("{m}m"),
        60..1440 => format!("{}h", m / 60),
        _ => format!("{}d", m / 1440),
    }
}

/// The status in words, and its explanation.
fn status_text(i: &OverviewItem) -> (String, String) {
    let full = i.person.as_ref().map(|p| p.name.clone()).unwrap_or_default();
    let first = full.split_whitespace().next().unwrap_or_default();
    match i.reason {
        OverviewReason::AssignedToMe => ("Assigned to you".into(), "Assigned to you and still in the Inbox".into()),
        OverviewReason::MyDraft => ("Your draft".into(), "You started writing and haven't sent it".into()),
        OverviewReason::Replying => (format!("{first} is replying"), format!("{full} is writing a reply right now")),
        OverviewReason::Assigned => (format!("Assigned to {first}"), format!("Needs a reply; assigned to {full}")),
        OverviewReason::HasDraft => (format!("{first} has a draft"), format!("{full} worked on a reply within the last working day")),
        OverviewReason::DraftReady => ("Draft ready".into(), format!("{full} wrote a draft: someone has to check and send it")),
        OverviewReason::Nobody => ("Nobody on it".into(), "Needs a reply and nobody has taken it".into()),
    }
}

#[component]
pub fn OverviewPage() -> impl IntoView {
    let ctx = ctx();
    let pathname = use_location().pathname;
    let navigate = use_navigate();
    let filter = RwSignal::new(None::<OverviewStatus>);
    let expanded = RwSignal::new(HashSet::<String>::new());
    // On the screen: rows keep their place until the page or a filter is opened.
    let shown = RwSignal::new(None::<Overview>);
    // The same data in the server's order.
    let latest = StoredValue::new(None::<Overview>);
    let error = RwSignal::new(None::<String>);
    let tick = RwSignal::new(0u32);
    let loaded_at = StoredValue::new(0i64);
    let pending = StoredValue::new(false);

    // There is only one overview, for all mailboxes.
    // (By the address: the mailbox already changes while a conversation opens.)
    Effect::new(move |_| {
        let path = pathname.get();
        if path.ends_with("/overview") && path != PATH {
            navigate(PATH, leptos_router::NavigateOptions { replace: true, ..Default::default() });
        }
    });

    let load = move || {
        loaded_at.set_value(util::now_ms());
        spawn_local(async move {
            let r = api::get::<Overview>("/overview").await;
            // The page may be gone by now.
            if latest.is_disposed() {
                return;
            }
            match r {
                Ok(o) => {
                    latest.set_value(Some(o.clone()));
                    shown.update(|s| {
                        *s = Some(match s.as_ref() {
                            Some(old) => o.in_order_of(old),
                            None => o,
                        })
                    });
                    error.set(None);
                }
                Err(e) => error.set(Some(e.message)),
            }
        });
    };
    // One reload for a burst of changes.
    let reload_soon = move || {
        if pending.get_value() {
            return;
        }
        pending.set_value(true);
        let wait = (loaded_at.get_value() + RELOAD_MS - util::now_ms()).clamp(200, RELOAD_MS);
        util::after(wait as u32, move || {
            if pending.try_update_value(|p| *p = false).is_some() {
                load();
            }
        });
    };
    Effect::new(move |opened: Option<()>| {
        ctx.mail_version.track();
        ctx.presence.track();
        if opened.is_some() {
            reload_soon();
            return;
        }
        ctx.last_list.set(Some(PATH.into()));
        // Back from a conversation: the same rows at the same place.
        if let Some(spot) = ctx.overview_spot.try_update_untracked(|s| s.take()).flatten() {
            filter.set(spot.filter);
            expanded.set(spot.expanded);
            shown.set(Some(spot.shown));
            util::after(50, move || util::scroll_to(spot.scroll));
        }
        load();
    });
    // Ages go on while the page is open; a failed refresh is tried again.
    Effect::new(move |_| {
        let every_minute = move || {
            tick.update(|t| *t = t.wrapping_add(1));
            if error.with_untracked(|e| e.is_some()) {
                load();
            }
        };
        if let Ok(h) = set_interval_with_handle(every_minute, std::time::Duration::from_secs(60)) {
            on_cleanup(move || h.clear());
        }
    });
    // Next and previous in a conversation follow the rows here.
    Effect::new(move |_| {
        let f = filter.get();
        let order = shown.with(|s| {
            let boxes = s.iter().flat_map(|o| &o.inboxes);
            boxes
                .flat_map(|b| latest.with_value(|l| visible(b, f, expanded.with(|e| e.contains(&b.inbox_id)), l)))
                .filter(|i| !i.thread.thread_id.starts_with("draft:"))
                .map(|i| (i.thread.inbox_slug, i.thread.thread_id))
                .collect::<Vec<_>>()
        });
        ctx.thread_order.set(order);
    });

    let remember = move || {
        if let Some(o) = shown.get_untracked() {
            ctx.overview_spot.set(Some(OverviewSpot { shown: o, filter: filter.get_untracked(), expanded: expanded.get_untracked(), scroll: util::scroll_y() }));
        }
    };
    let take = move |t: &ThreadSummary| {
        let req = ActionRequest { inbox_id: t.inbox_id.clone(), thread_ids: vec![t.thread_id.clone()], action: ThreadAction::Take };
        spawn_local(async move {
            match api::post::<_, ActionResult>("/threads/actions", &req).await {
                Ok(r) => ctx.toast(r.message, r.undo_token.map(Undo::Action)),
                Err(e) => ctx.error(&e),
            }
            ctx.refresh_me();
            // Also after "Ana already took this": show who has it.
            if !latest.is_disposed() {
                load();
            }
        });
    };

    let sum = move |f| shown.with(|s| s.iter().flat_map(|o| &o.inboxes).map(|b| count(b, f)).sum::<i64>());
    let title = move || match sum(Some(OverviewStatus::Mine)) {
        0 => "Overview — PoPosta".to_string(),
        n => format!("({n}) Overview — PoPosta"),
    };

    let row = move |i: OverviewItem| {
        let t = i.thread.clone();
        let (label, why) = status_text(&i);
        let class = match i.status {
            OverviewStatus::Mine => "ov-status mine",
            OverviewStatus::Free => "ov-status free",
            OverviewStatus::Team => "ov-status team",
        };
        let draft = t.thread_id.strip_prefix("draft:").map(str::to_string);
        let who = match (&draft, &t.sent_to) {
            (Some(_), Some(to)) => format!("To: {to}"),
            (Some(_), None) => "New message".into(),
            _ => t.senders.first().cloned().unwrap_or_default(),
        };
        // Someone may be writing on a conversation that is mine.
        let (inbox_id, thread_id, active) = (t.inbox_id.clone(), t.thread_id.clone(), t.active.clone());
        let mine = i.status == OverviewStatus::Mine;
        let live = move || mine.then(|| util::presence_text(&ctx.active_on(&inbox_id, &thread_id).unwrap_or_else(|| active.clone()))).flatten();
        let since = i.since;
        let content = view! {
            <span class=class title=why>
                {i.person.clone().filter(|_| i.status == OverviewStatus::Team).map(|p| view! { <Avatar person=p class="mini"/> })}
                <span>{label}</span>
            </span>
            <span class="ov-who">{who}</span>
            <span class="ov-text">
                {move || live().map(|l| view! { <span class="replying">{l}" · "</span> })}
                <strong>{t.subject.clone()}</strong>
                <span class="snippet">{format!(" · {}", t.snippet)}</span>
            </span>
            <time title=util::full_time(since)>{move || { tick.track(); age(util::now_ms() - since) }}</time>
        };
        let can_take = i.status == OverviewStatus::Free && draft.is_none() && ctx.inbox(&t.inbox_id).is_some_and(|b| b.role >= Role::User);
        let main = match draft {
            Some(id) => view! { <button class="ov-main" on:click=move |_| crate::mailbox::open_draft(ctx, id.clone())>{content}</button> }.into_any(),
            None => view! {
                <A href=format!("/i/{}/t/{}", t.inbox_slug, t.thread_id) attr:class="ov-main" on:click=move |_| remember()>{content}</A>
            }.into_any(),
        };
        let aria = format!("Take it: {}", t.subject);
        let unread = t.unread;
        view! {
            <li class="ov-row" class:unread=unread>
                {main}
                {can_take.then(|| view! {
                    <button class="icon-text ov-take" title="Assign it to yourself" aria-label=aria on:click=move |_| take(&t)>"Take it"</button>
                })}
            </li>
        }
    };

    let mailbox = move |b: OverviewInbox| {
        let info = ctx.inbox(&b.inbox_id)?;
        let f = filter.get();
        let n = count(&b, f);
        if n == 0 {
            return None;
        }
        let all = expanded.with(|e| e.contains(&b.inbox_id));
        let items = latest.with_value(|l| visible(&b, f, all, l));
        let counts: Vec<String> = [(b.mine, "for you"), (b.free, "nobody on it"), (b.team, "with colleagues")]
            .into_iter()
            .filter(|c| c.0 > 0)
            .map(|(n, what)| format!("{n} {what}"))
            .collect();
        let (id, slug) = (b.inbox_id.clone(), info.slug.clone());
        let more = if !all && n as usize > items.len() {
            Some(view! { <button class="ov-more" on:click=move |_| { expanded.update(|e| { e.insert(id.clone()); }); }>{format!("Show all {n}")}</button> }.into_any())
        } else if n as usize > items.len() {
            // The server sends only the longest waiting ones.
            Some(view! { <A href=format!("/i/{slug}/waiting") attr:class="ov-more">{format!("{} more: open Waiting for reply", n as usize - items.len())}</A> }.into_any())
        } else {
            None
        };
        Some(view! {
            <section class="ov-box">
                <A href=format!("/i/{}/inbox", info.slug) attr:class="ov-head" attr:title=info.address.clone()>
                    <MailboxMark mark=info.mark.clone() icon=info.icon.clone()/>
                    <span class="workspace-copy"><b>{info.display_name.clone()}</b><small>{counts.join(" · ")}</small></span>
                </A>
                <ul>{items.into_iter().map(row).collect_view()}</ul>
                {more}
            </section>
        })
    };

    view! {
        <Title text=title/>
        <section class="overview">
            <div class="mail-controls">
                <div class="toolbar">
                    <div class="segmented" role="group" aria-label="Show">
                        {FILTERS.into_iter().map(|(f, label)| view! {
                            <button class:on=move || filter.get() == f aria-pressed=move || (filter.get() == f).to_string()
                                on:click=move |_| {
                                    filter.set(f);
                                    // A fresh look: the longest waiting first again.
                                    if let Some(o) = latest.get_value() { shown.set(Some(o)); }
                                }>
                                {label}
                                {move || (sum(f) > 0).then(|| view! { <span class="ov-count">{sum(f)}</span> })}
                            </button>
                        }).collect_view()}
                    </div>
                </div>
            </div>
            <div class="ov-body">
                {move || error.get().filter(|_| shown.with(|s| s.is_some())).map(|_| view! {
                    <div class="notice warn" role="status">
                        <span>"Couldn't refresh, so this may be out of date."</span>
                        <button class="link" on:click=move |_| load()>"Try again"</button>
                    </div>
                })}
                {move || {
                    let Some(o) = shown.get() else {
                        return match error.get() {
                            Some(e) => view! { <div class="empty">{e}</div> }.into_any(),
                            None => view! { <div class="loading-state"><span class="spinner"></span>"Loading the overview…"</div> }.into_any(),
                        };
                    };
                    if o.inboxes.is_empty() {
                        return view! { <div class="empty">"You don't have a mailbox yet."</div> }.into_any();
                    }
                    let f = filter.get();
                    let nothing = o.inboxes.iter().all(|b| count(b, f) == 0).then(|| match f {
                        None => "All done: nothing is waiting in any mailbox.",
                        Some(OverviewStatus::Mine) => "Nothing for you right now.",
                        Some(OverviewStatus::Free) => "Nothing is waiting without someone on it.",
                        Some(OverviewStatus::Team) => "Colleagues aren't working on anything right now.",
                    });
                    let quiet: Vec<InboxInfo> = if f.is_none() && nothing.is_none() {
                        o.inboxes.iter().filter(|b| b.total() == 0).filter_map(|b| ctx.inbox(&b.inbox_id)).collect()
                    } else {
                        vec![]
                    };
                    view! {
                        {nothing.map(|n| view! { <div class="empty"><i inner_html=icon("check")></i><p>{n}</p></div> })}
                        {o.inboxes.into_iter().filter_map(mailbox).collect_view()}
                        {(!quiet.is_empty()).then(|| view! {
                            <p class="ov-quiet">"Nothing to do in "
                                {quiet.into_iter().enumerate().map(|(n, i)| view! {
                                    {(n > 0).then_some(", ")}<A href=format!("/i/{}/inbox", i.slug)>{i.display_name}</A>
                                }).collect_view()}
                            </p>
                        })}
                    }.into_any()
                }}
            </div>
        </section>
    }
}

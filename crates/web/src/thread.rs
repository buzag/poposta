//! One conversation: messages, live presence, shared drafts and replies.

use crate::api;
use crate::compose::Composer;
use crate::state::{ctx, label_style, Cmd, ComposeInit};
use crate::util::{self, icon};
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::hooks::{use_location, use_navigate, use_params_map};
use poposta_api_types::*;

fn frame_doc(html: &str) -> String {
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline'; font-src 'self'"><base target="_blank"><style>html,body{{margin:0;padding:0;background:transparent}}body{{font:14px/1.55 Inter,-apple-system,"Segoe UI",sans-serif;color:#24242a;overflow-wrap:anywhere;padding:12px 14px}}img{{max-width:100%;height:auto}}a{{color:#5746a3}}blockquote{{margin:0 0 0 .8ex;border-left:2px solid #ddd;padding-left:1ex;color:#555}}table{{max-width:100%}}</style></head><body>{html}</body></html>"#
    )
}

/// A conversation on its own page (/i/:inbox/t/:thread).
#[component]
pub fn ThreadPage() -> impl IntoView {
    let params = use_params_map();
    let inbox_slug = Signal::derive(move || params.read().get("inbox").unwrap_or_default());
    let thread_id = Signal::derive(move || params.read().get("thread").unwrap_or_default());
    view! { <ThreadView inbox_slug thread_id/> }
}

/// One conversation. `pane`: shown beside the mail list (reading pane), where
/// Back closes the pane and moving on opens the next conversation in place.
#[component]
pub fn ThreadView(#[prop(into)] inbox_slug: Signal<String>, #[prop(into)] thread_id: Signal<String>, #[prop(optional)] pane: bool) -> impl IntoView {
    let ctx = ctx();
    let navigate = use_navigate();
    let location = use_location();
    let inbox_slug = Memo::new(move |_| inbox_slug.get());
    let thread_id = Memo::new(move |_| thread_id.get());

    let detail = RwSignal::new(None::<ThreadDetail>);
    let thread_messages = Memo::new(move |_| detail.with(|d| d.as_ref().map(|d| (d.inbox_slug.clone(), d.messages.clone()))));
    let error = RwSignal::new(None::<String>);
    let resize = window_event_listener(leptos::ev::resize, |_| fit_frames(None));
    on_cleanup(move || resize.remove());
    let show_images = RwSignal::new(false);
    let composer = RwSignal::new(None::<ComposeInit>);
    // Lives here so the label picker stays open while the thread refreshes.
    let labels_open = RwSignal::new(false);
    let members = RwSignal::new(Vec::<Member>::new());

    let load = move || {
        let (slug, tid, imgs) = (inbox_slug.get_untracked(), thread_id.get_untracked(), show_images.get_untracked());
        spawn_local(async move {
            let url = format!("/threads/{}/{}?read=true&images={imgs}", api::enc(&slug), api::enc(&tid));
            match api::get::<ThreadDetail>(&url).await {
                Ok(d) => {
                    detail.set(Some(d));
                    error.set(None);
                }
                Err(e) => error.set(Some(e.message)),
            }
        });
    };

    // Resume my own draft on this thread (once /me and the thread are both
    // loaded), unless I just closed it. By conversation, not by draft: the
    // text saved while closing can make a draft this page hasn't seen yet.
    let dismissed = RwSignal::new(std::collections::HashSet::<String>::new());
    Effect::new(move |_| {
        let Some(me) = ctx.me.with(|m| m.as_ref().map(|m| m.user.id.clone())) else { return };
        if composer.with(|c| c.is_some()) || dismissed.with(|s| s.contains(&thread_id.get_untracked())) {
            return;
        }
        let Some(d) = detail.get() else { return };
        // A draft already open in the New message window stays there.
        let in_window = ctx.compose.with(|c| c.as_ref().and_then(|c| c.draft_id.clone()));
        if let Some(mine) = d.drafts.iter().find(|x| x.editor.id == me && in_window.as_deref() != Some(x.id.as_str())) {
            let mut init = ComposeInit::from_draft(mine);
            init.seen_latest = d.messages.last().map(|m| m.id.clone());
            composer.set(Some(init));
        }
    });
    // Undoing a discard or a send brings the draft back into the conversation.
    Effect::new(move |seen: Option<u64>| {
        let n = ctx.draft_restored.get();
        if seen.is_some_and(|s| s != n) {
            dismissed.update(|s| s.clear());
        }
        n
    });
    let close_composer = move || {
        dismissed.update(|s| { s.insert(thread_id.get_untracked()); });
        composer.set(None);
    };

    // Load on open / thread change / "show images".
    Effect::new(move |_| {
        let _ = (inbox_slug.get(), thread_id.get(), show_images.get());
        load();
    });
    // Reset per-thread UI when moving between threads.
    Effect::new(move |prev: Option<String>| {
        let t = thread_id.get();
        if prev.is_some() && prev.as_deref() != Some(&t) {
            composer.set(None);
            show_images.set(false);
            detail.set(None);
        }
        if pane {
            util::scroll_el_top("reading-pane");
        } else {
            util::scroll_top();
        }
        t
    });
    // Live: refetch when this thread changes.
    Effect::new(move |seen: Option<u64>| {
        let v = ctx.mail_version.get();
        if seen.is_some() && seen != Some(v) {
            let relevant = match (ctx.last_change.get_untracked(), detail.get_untracked()) {
                (Some((inbox, threads, _)), Some(d)) => inbox == d.inbox_id && (threads.is_empty() || threads.contains(&d.thread_id)),
                _ => true,
            };
            if relevant {
                load();
            }
        }
        v
    });
    // Members for the assignee picker.
    Effect::new(move |_| {
        let slug = inbox_slug.get();
        spawn_local(async move {
            if let Ok(m) = api::get::<Vec<Member>>(&format!("/inboxes/{}/members", api::enc(&slug))).await {
                members.set(m.into_iter().filter(|m| !m.pending).collect());
            }
        });
    });
    // Presence: viewing, or replying while the composer is open.
    Effect::new(move |_| {
        let d = detail.get();
        let replying = composer.with(|c| c.is_some());
        if let Some(d) = d {
            let current = ctx.my_presence.get_untracked();
            let activity = if replying {
                match current {
                    Some((_, _, Some(Activity::Typing))) => Activity::Typing,
                    _ => Activity::Replying,
                }
            } else {
                Activity::Viewing
            };
            ctx.my_presence.set(Some((d.inbox_id.clone(), Some(d.thread_id.clone()), Some(activity))));
        }
    });
    on_cleanup(move || ctx.my_presence.set(None));

    let role = move || ctx.inbox(&inbox_slug.get()).map(|i| i.role).unwrap_or(Role::Viewer);
    let back_href = move || {
        if pane {
            // The list this pane sits in, without the open conversation.
            util::with_param(&location.pathname.get_untracked(), &location.search.get_untracked(), "open", None)
        } else {
            ctx.last_list.get().unwrap_or_else(|| format!("/i/{}/inbox", inbox_slug.get()))
        }
    };
    let go_back = {
        let navigate = navigate.clone();
        move || navigate(&back_href(), Default::default())
    };
    let act = move |a: ThreadAction| {
        if let Some(d) = detail.get_untracked() {
            ctx.act(d.inbox_id, vec![d.thread_id], a);
        }
    };
    let position = move || {
        let order = ctx.thread_order.get();
        let t = thread_id.get();
        let idx = order.iter().position(|(_, x)| *x == t);
        (idx, order.len())
    };
    let step = {
        let navigate = navigate.clone();
        move |delta: i64| {
            let order = ctx.thread_order.get_untracked();
            let t = thread_id.get_untracked();
            if let Some(i) = order.iter().position(|(_, x)| *x == t) {
                let j = i as i64 + delta;
                if j >= 0 && (j as usize) < order.len() {
                    let (slug, tid) = &order[j as usize];
                    let target = if pane {
                        util::with_param(&location.pathname.get_untracked(), &location.search.get_untracked(), "open", Some(&format!("{slug}/{tid}")))
                    } else {
                        format!("/i/{slug}/t/{tid}")
                    };
                    navigate(&target, Default::default());
                }
            }
        }
    };
    // After archive, trash, spam, mark unread or send & archive: on to the
    // next conversation, or back to the list (the "After archiving" setting).
    let leave = {
        let go_back = go_back.clone();
        let navigate = navigate.clone();
        move || {
            if ctx.after_archive.get_untracked() == "list" {
                return go_back();
            }
            let order = ctx.thread_order.get_untracked();
            let t = thread_id.get_untracked();
            let next = order.iter().position(|(_, x)| *x == t).and_then(|i| order.get(i + 1).or_else(|| i.checked_sub(1).and_then(|p| order.get(p))));
            match next {
                // In the reading pane the list stays and opens the next one;
                // on the full-page view (phones) go to that conversation.
                Some((slug, tid)) if pane => navigate(
                    &util::with_param(&location.pathname.get_untracked(), &location.search.get_untracked(), "open", Some(&format!("{slug}/{tid}"))),
                    Default::default(),
                ),
                Some((slug, tid)) => navigate(&format!("/i/{slug}/t/{tid}"), Default::default()),
                None => go_back(),
            }
        }
    };

    // Reply to message `idx` (None = the latest).
    let reply_to = move |idx: Option<usize>, all: bool| {
        let Some(d) = detail.get_untracked() else { return };
        if role() < Role::Drafter {
            ctx.toast("Viewers can read but not reply", None);
            return;
        }
        let target = idx.and_then(|i| d.messages.get(i)).or(d.messages.last()).cloned();
        let r = match &target {
            Some(m) if !m.reply_all.from_address.is_empty() => if all { m.reply_all.clone() } else { m.reply_sender.clone() },
            _ => if all { d.reply_all.clone() } else { d.reply_sender.clone() },
        };
        composer.set(Some(ComposeInit {
            inbox_id: d.inbox_id.clone(),
            thread_id: Some(d.thread_id.clone()),
            in_reply_to: r.in_reply_to.clone(),
            from: r.from_address.clone(),
            to: r.to.join(", "),
            cc: r.cc.join(", "),
            subject: r.subject.clone(),
            seen_latest: d.messages.last().map(|m| m.id.clone()),
            quote: target.as_ref().map(|m| {
                format!(
                    "<div class=\"quote\">On {}, {} wrote:<blockquote>{}</blockquote></div>",
                    poposta_core::display::escape_html(&util::full_time(m.received_at)),
                    poposta_core::display::escape_html(&format!("{} <{}>", m.from.display(), m.from.email)),
                    util::text_html(m.text.trim())
                )
            }),
            ..Default::default()
        }));
    };
    let reply = move |all: bool| reply_to(None, all);
    // Forward message `idx` (None = the latest): its formatted body, inline
    // images and attachments go along.
    let forward_msg = move |idx: Option<usize>| {
        let Some(d) = detail.get_untracked() else { return };
        if role() < Role::Drafter {
            return;
        }
        let Some(m) = idx.and_then(|i| d.messages.get(i)).or(d.messages.last()).cloned() else { return };
        let open_with = move |m: Message, html: String| {
            let to: Vec<String> = m.to.iter().map(|a| a.email.clone()).collect();
            let e = poposta_core::display::escape_html;
            let body = if html.trim().is_empty() { util::text_html(m.text.trim()) } else { html };
            let quote = format!(
                "<div class=\"quote\">---------- Forwarded message ---------<br>From: {} &lt;{}&gt;<br>Date: {}<br>Subject: {}<br>To: {}<br><br>{}</div>",
                e(&m.from.display()), e(&m.from.email), e(&util::full_time(m.received_at)), e(&m.subject), e(&to.join(", ")),
                body
            );
            let attachments = m.attachments.iter().map(|a| OutgoingAttachment {
                blob_id: a.blob_id.clone(),
                name: a.name.clone(),
                mime_type: a.mime_type.clone(),
                size: a.size,
            }).collect();
            composer.set(Some(ComposeInit {
                inbox_id: d.inbox_id.clone(),
                thread_id: Some(d.thread_id.clone()),
                in_reply_to: Some(m.id.clone()),
                from: d.reply_all.from_address.clone(),
                subject: poposta_core::display::forward_subject(&m.subject),
                quote: Some(quote),
                attachments,
                seen_latest: d.messages.last().map(|l| l.id.clone()),
                ..Default::default()
            }));
        };
        // Pictures from the web are hidden on screen until asked for; the
        // forward should carry them anyway, so fetch the message with them.
        if m.has_remote_images && !show_images.get_untracked() {
            let url = format!("/threads/{}/{}?images=true", api::enc(&inbox_slug.get_untracked()), api::enc(&thread_id.get_untracked()));
            spawn_local(async move {
                let html = match api::get::<ThreadDetail>(&url).await {
                    Ok(full) => full.messages.into_iter().find(|x| x.id == m.id).map(|x| x.html).unwrap_or_else(|| m.html.clone()),
                    Err(_) => m.html.clone(),
                };
                open_with(m, html);
            });
        } else {
            let html = m.html.clone();
            open_with(m, html);
        }
    };
    let forward = move || forward_msg(None);

    // Send & archive from the reply box: move on like Archive does.
    let leave_after_send = RwSignal::new(0u64);
    {
        let leave = leave.clone();
        Effect::new(move |prev: Option<u64>| {
            let n = leave_after_send.get();
            if prev.is_some() && n > 0 {
                leave();
            }
            n
        });
    }
    // Keyboard commands.
    {
        let go_back = go_back.clone();
        let leave = leave.clone();
        let step = step.clone();
        Effect::new(move |seen: Option<u64>| {
            let (n, cmd) = ctx.command.get();
            if seen.is_none() || seen == Some(n) {
                return n;
            }
            let Some(d) = detail.get_untracked() else { return n };
            match cmd {
                Some(Cmd::Back) => go_back(),
                // In the reading pane the list moves the cursor (and opens).
                Some(Cmd::Next) if !pane => step(1),
                Some(Cmd::Prev) if !pane => step(-1),
                Some(Cmd::ReplyAll) => reply(true),
                Some(Cmd::ReplySender) => reply(false),
                Some(Cmd::Forward) => forward(),
                Some(Cmd::Archive) if role() >= Role::User => {
                    act(if d.in_inbox { ThreadAction::Archive } else { ThreadAction::MoveToInbox });
                    leave();
                }
                Some(Cmd::MarkUnread) => {
                    act(ThreadAction::Unread);
                    leave();
                }
                Some(Cmd::MarkRead) => act(ThreadAction::Read),
                Some(Cmd::Star) if role() >= Role::User => act(if d.starred { ThreadAction::Unstar } else { ThreadAction::Star }),
                Some(Cmd::Trash) if role() >= Role::User => {
                    act(ThreadAction::Trash);
                    leave();
                }
                _ => {}
            }
            n
        });
    }

    let labels_of = move |d: &ThreadDetail| -> Vec<LabelInfo> {
        let all = ctx.inbox(&d.inbox_id).map(|i| i.labels).unwrap_or_default();
        d.labels.iter().filter_map(|l| all.iter().find(|x| &x.id == l).cloned()).collect()
    };
    let presence = move || -> Vec<PresenceEntry> {
        detail.with(|d| match d {
            Some(d) => ctx.active_on(&d.inbox_id, &d.thread_id).unwrap_or_else(|| d.active.clone()),
            None => vec![],
        })
    };

    let back_btn = go_back.clone();
    let after_action = leave.clone();
    let after_action2 = leave.clone();
    let after_action3 = leave.clone();
    let step_prev = step.clone();
    let step_next = step.clone();

    view! {
        <section id="conversation">
            <div class="thread-toolbar">
                <div>
                    {if pane {
                        let back_btn = back_btn.clone();
                        view! { <button class="icon-text" data-tip="Close (u)" on:click=move |_| back_btn()><i inner_html=icon("close")></i><span>"Close"</span></button> }.into_any()
                    } else {
                        view! { <button class="icon-text" data-tip="Back (u)" on:click=move |_| back_btn()><i inner_html=icon("back")></i><span>"Back"</span></button> }.into_any()
                    }}
                    <Show when=move || { role() >= Role::User && detail.with(|d| d.is_some()) }>
                        {
                            let after_action = after_action.clone();
                            let after_action2 = after_action2.clone();
                            let after_action3 = after_action3.clone();
                            move || {
                                let d = detail.get().unwrap();
                                let a1 = after_action.clone();
                                let a2 = after_action2.clone();
                                let a3 = after_action3.clone();
                                view! {
                                    {if d.in_trash {
                                        view! { <button class="icon-text" on:click=move |_| { act(ThreadAction::Untrash); a1(); }><i inner_html=icon("inbox")></i><span>"Restore"</span></button> }.into_any()
                                    } else if d.in_spam {
                                        view! { <button class="icon-text" on:click=move |_| { act(ThreadAction::NotSpam); a1(); }><i inner_html=icon("inbox")></i><span>"Not spam"</span></button> }.into_any()
                                    } else if d.in_inbox {
                                        view! { <button class="icon-text" data-tip="Archive (e)" on:click=move |_| { act(ThreadAction::Archive); a1(); }><i inner_html=icon("archive")></i><span>"Archive"</span></button> }.into_any()
                                    } else {
                                        view! { <button class="icon-text" on:click=move |_| { act(ThreadAction::MoveToInbox); a1(); }><i inner_html=icon("inbox")></i><span>"Move to Inbox"</span></button> }.into_any()
                                    }}
                                    {(!d.in_spam && !d.in_trash).then(|| view! {
                                        <button class="icon" data-tip="Report spam" aria-label="Report spam" on:click=move |_| { act(ThreadAction::Spam); a2(); }><i inner_html=icon("spam")></i></button>
                                    })}
                                    {(!d.in_trash).then(|| view! {
                                        <button class="icon" data-tip="Move to Trash (#)" aria-label="Move to Trash" on:click=move |_| { act(ThreadAction::Trash); a3(); }><i inner_html=icon("trash")></i></button>
                                    })}
                                }
                            }
                        }
                    </Show>
                    <button class="icon-text" data-tip="Mark unread (Shift+U)" on:click={
                        let gb = leave.clone();
                        move |_| { act(ThreadAction::Unread); gb(); }
                    }><i inner_html=icon("mail")></i><span>"Mark unread"</span></button>
                    <Show when=move || { role() >= Role::User }>
                        <label class="thread-label">
                            <i inner_html=icon("assign")></i>
                            <select aria-label="Assign" on:change=move |ev| {
                                let v = event_target_value(&ev);
                                act(ThreadAction::Assign { assignee_id: if v.is_empty() { None } else { Some(v) } });
                            }>
                                <option value="" selected=move || detail.with(|d| d.as_ref().and_then(|d| d.assignee.clone()).is_none())>"Unassigned"</option>
                                {move || {
                                    let current = detail.with(|d| d.as_ref().and_then(|d| d.assignee.as_ref().map(|a| a.id.clone())));
                                    members.get().into_iter().filter_map(|m| m.person).map(|p| {
                                        let sel = current.as_deref() == Some(p.id.as_str());
                                        view! { <option value=p.id.clone() selected=sel>{p.name.clone()}</option> }
                                    }).collect_view()
                                }}
                            </select>
                        </label>
                    </Show>
                </div>
                <div>
                    <button class="icon" data-tip="Copy link to share" aria-label="Copy link to this conversation" on:click=move |_| {
                        let url = format!("{}/i/{}/t/{}", util::origin(), inbox_slug.get_untracked(), thread_id.get_untracked());
                        crate::ui::copy_text(&url);
                        ctx.toast("Link copied — colleagues with access to this mailbox can open it", None);
                    }><i inner_html=icon("link")></i></button>
                    <span class="thread-position">{move || match position() { (Some(i), n) => format!("{} of {n}", i + 1), _ => String::new() }}</span>
                    <button class="icon" aria-label="Previous conversation (k)" data-tip="Newer conversation (k)" prop:disabled=move || !matches!(position(), (Some(i), _) if i > 0)
                        on:click=move |_| step_prev(-1)><i inner_html=icon("left")></i></button>
                    <button class="icon" aria-label="Next conversation (j)" data-tip="Older conversation (j)" prop:disabled=move || !matches!(position(), (Some(i), n) if i + 1 < n)
                        on:click=move |_| step_next(1)><i inner_html=icon("chevron")></i></button>
                </div>
            </div>

            {move || error.get().map(|e| view! { <div class="empty">{e}</div> })}
            {move || detail.with(|d| d.is_none() && error.with(|e| e.is_none())).then(|| view! { <div class="loading-state"><span class="spinner"></span>"Loading conversation…"</div> })}

            {move || thread_messages.get().map(|(msg_slug, messages)| {
                let count = messages.len();
                let has_remote = messages.iter().any(|m| m.has_remote_images);
                view! {
                    <div class="thread-content">
                        // Heading and drafts follow every refresh; the messages
                        // are rebuilt only when they change, so a draft autosave
                        // doesn't reload their frames (images blinked).
                        {move || detail.get().map(|d| {
                        let labels = labels_of(&d);
                        let removable = role() >= Role::User;
                        let seen_by = d.seen_by.clone();
                        let assignee = d.assignee.clone();
                        view! {
                        <div class="thread-heading">
                            <Show when=move || { role() >= Role::User }>
                                <button class="icon star heading-star" class:on=move || detail.with(|d| d.as_ref().map(|d| d.starred).unwrap_or(false))
                                    data-tip="Star (s)" aria-label="Star this conversation"
                                    on:click=move |_| if let Some(d) = detail.get_untracked() { act(if d.starred { ThreadAction::Unstar } else { ThreadAction::Star }) }>
                                    <i inner_html=icon("star")></i>
                                </button>
                            </Show>
                            <h1 id="thread-subject" tabindex="-1">{poposta_core::display::base_subject(&d.subject)}</h1>
                            {labels.into_iter().map(|l| {
                                let id = l.id.clone();
                                view! {
                                    <span class="tag" style=label_style(l.color)>{l.name.clone()}
                                        {removable.then(|| view! { <button class="tag-x" aria-label="Remove label" data-tip="Remove label" on:click=move |_| act(ThreadAction::RemoveLabel { label_id: id.clone() })>"×"</button> })}
                                    </span>
                                }
                            }).collect_view()}
                            {removable.then(|| view! { <LabelPicker inbox_id=d.inbox_id.clone() thread_id=d.thread_id.clone() have=d.labels.clone() open=labels_open/> })}
                            {assignee.map(|a| view! { <span class="assignee"><crate::ui::Avatar person=a.clone() class="mini"/>{format!("Assigned to {}", a.name)}</span> })}
                        </div>
                        <div class="live-row">
                            {move || {
                                let p = presence();
                                (!p.is_empty()).then(|| view! {
                                    <span class="stack">{p.iter().map(|e| view! {
                                        <crate::ui::Avatar person=e.person.clone() class=if e.activity == Activity::Typing { "typing" } else { "" }
                                            title=format!("{} is {}", e.person.name, match e.activity { Activity::Viewing => "viewing", Activity::Replying => "replying", Activity::Typing => "typing" })/>
                                    }).collect_view()}</span>
                                    <span class="live-text">
                                        {util::presence_text(&p).unwrap_or_else(|| format!("{} viewing", p.iter().map(|e| e.person.name.split_whitespace().next().unwrap_or("").to_string()).collect::<Vec<_>>().join(", ")))}
                                        {p.iter().any(|e| e.activity == Activity::Typing).then(|| view! { <span class="dots"><i></i><i></i><i></i></span> })}
                                    </span>
                                })
                            }}
                            {(!seen_by.is_empty()).then(|| view! {
                                <span class="seen-by"><i inner_html=icon("eye")></i>
                                    {format!("Seen by {}", seen_by.iter().map(|p| p.name.split_whitespace().next().unwrap_or("").to_string()).collect::<Vec<_>>().join(", "))}
                                </span>
                            })}
                        </div>
                        {why_line(&d, role() >= Role::User, load)}
                        }
                        })}
                        {(has_remote && !show_images.get_untracked()).then(|| view! {
                            <div class="notice">"Remote images are hidden to protect your privacy. "
                                <button class="link" on:click=move |_| show_images.set(true)>"Show images"</button>
                            </div>
                        })}
                        {messages.into_iter().enumerate().map(|(i, m)| {
                            let open = i + 1 == count || m.unread;
                            let doc = frame_doc(&m.html);
                            let to_line: Vec<String> = m.to.iter().map(|a| a.email.clone()).collect();
                            let cc_line: Vec<String> = m.cc.iter().map(|a| a.email.clone()).collect();
                            let initials = poposta_core::display::initials(&m.from.display());
                            let color = poposta_core::display::avatar_color(&m.from.email);
                            let original = format!("/api/v1/messages/{}/{}/original", api::enc(&msg_slug), api::enc(&m.id));
                            let menu_open = RwSignal::new(false);
                            view! {
                                <details class="thread-item" open=open on:toggle=move |ev| fit_frames_in(&ev)>
                                    <summary>
                                        <crate::ui::SenderAvatar src=m.sender_avatar.clone() initials=initials color=color.to_string() brand=m.sender_brand/>
                                        <span class="thread-person">
                                            <b>{m.from.display()}{sender_mark(&m)}{m.unread.then(|| view! { <span class="unread-dot" title="Unread"></span> })}</b>
                                            <small>{m.preview.clone()}</small>
                                        </span>
                                        <time>{util::full_time(m.received_at)}</time>
                                        <span class="msg-actions">
                                            <Show when=move || { role() >= Role::Drafter }>
                                                <button class="icon" data-tip="Reply" aria-label="Reply to this message"
                                                    on:click=move |ev| { ev.prevent_default(); ev.stop_propagation(); reply_to(Some(i), false) }>
                                                    <i inner_html=icon("reply")></i></button>
                                                <button class="icon" data-tip="Reply all" aria-label="Reply all to this message"
                                                    on:click=move |ev| { ev.prevent_default(); ev.stop_propagation(); reply_to(Some(i), true) }>
                                                    <i inner_html=icon("replyAll")></i></button>
                                                <button class="icon" data-tip="Forward" aria-label="Forward this message"
                                                    on:click=move |ev| { ev.prevent_default(); ev.stop_propagation(); forward_msg(Some(i)) }>
                                                    <i inner_html=icon("forward")></i></button>
                                            </Show>
                                            <span class="msg-menu-wrap">
                                                <button class="icon" data-tip="More" aria-label="More actions for this message" aria-haspopup="menu"
                                                    on:click=move |ev| { ev.prevent_default(); ev.stop_propagation(); menu_open.update(|o| *o = !*o) }>
                                                    <i inner_html=icon("dots")></i></button>
                                                <Show when=move || menu_open.get()>
                                                    <div class="menu-backdrop" on:click=move |ev| { ev.prevent_default(); ev.stop_propagation(); menu_open.set(false) }></div>
                                                    <div class="account-menu msg-menu" role="menu">
                                                        <a class="menu-item" href=original.clone() target="_blank" rel="external noopener"
                                                            on:click=move |ev| { ev.stop_propagation(); menu_open.set(false) }>
                                                            <i inner_html=icon("file")></i>"Show original"<small>"opens in a new tab"</small>
                                                        </a>
                                                    </div>
                                                </Show>
                                            </span>
                                        </span>
                                        <i class="msg-chev" inner_html=icon("chevron")></i>
                                    </summary>
                                    <div class="thread-message">
                                        <small>{m.from.email.clone()}{m.sent_by.clone().map(|p| view! { <span class="sent-by">{format!(" · Sent by {}", p.name)}</span> })}</small>
                                        <small>{format!("To: {}", to_line.join(", "))}</small>
                                        {(!cc_line.is_empty()).then(|| view! { <small>{format!("Cc: {}", cc_line.join(", "))}</small> })}
                                        <iframe class="mail-frame" title="Message" sandbox="allow-same-origin allow-popups allow-popups-to-escape-sandbox"
                                            srcdoc=doc on:load=move |ev| resize_frame(&ev)></iframe>
                                        {(!m.attachments.is_empty()).then(|| view! {
                                            <div class="attachments">
                                                {m.attachments.iter().map(|a| {
                                                    let dl = format!("{}&download=true", a.url);
                                                    let ext = a.name.rsplit_once('.').map(|(_, e)| format!(".{}", e.to_lowercase())).filter(|e| e.len() <= 8).unwrap_or_default();
                                                    // Files the browser can show open in a new tab; others download.
                                                    let viewable = util::viewable_inline(&a.mime_type);
                                                    let open_href = if viewable { a.url.clone() } else { dl.clone() };
                                                    view! {
                                                        <div class="attachment">
                                                            <a class="attachment-open" href=open_href rel="external noopener" target=viewable.then_some("_blank")
                                                                download=(!viewable).then(|| a.name.clone()) title=if viewable { "Open in a new tab" } else { "Download" }>
                                                                {if a.is_image {
                                                                    view! { <img src=a.url.clone() alt=a.name.clone() loading="lazy"/> }.into_any()
                                                                } else {
                                                                    view! { <i inner_html=icon("file")></i> }.into_any()
                                                                }}
                                                                <span><b>{a.name.clone()}</b><small>{util::human_size(a.size)}{(!ext.is_empty()).then(|| format!(" · {ext}"))}</small></span>
                                                            </a>
                                                            <a class="attachment-dl" href=dl rel="external" download=a.name.clone()>"Download"</a>
                                                        </div>
                                                    }
                                                }).collect_view()}
                                            </div>
                                        })}
                                    </div>
                                </details>
                            }
                        }).collect_view()}

                        {move || detail.get().map(|d| {
                        let me_id = ctx.me.with(|m| m.as_ref().map(|m| m.user.id.clone()).unwrap_or_default());
                        let inbox_id = d.inbox_id.clone();
                        d.drafts.into_iter().filter(|x| x.editor.id != me_id).map(|dr| {
                            let id = dr.id.clone();
                            let can_take = role() >= Role::Drafter;
                            let iid = inbox_id.clone();
                            view! {
                                <div class="draft-preview">
                                    <div class="draft-head">
                                        <crate::ui::Avatar person=dr.editor.clone() class="mini"/>
                                        <b>{format!("{} is drafting a reply", dr.editor.name)}</b>
                                        <small>{format!("updated {}", util::list_time(dr.updated_at))}</small>
                                        {can_take.then(|| view! {
                                            <button class="icon-text" on:click=move |_| {
                                                let id = id.clone();
                                                let iid = iid.clone();
                                                let editor_name = dr.editor.name.clone();
                                                spawn_local(async move {
                                                    match api::post::<_, DraftInfo>(&format!("/drafts/{id}/takeover"), &()).await {
                                                        Ok(d) => {
                                                            let mut init = ComposeInit::from_draft(&d);
                                                            init.inbox_id = iid;
                                                            composer.set(Some(init));
                                                            ctx.toast(format!("You took over the draft from {editor_name}"), None);
                                                        }
                                                        Err(e) => ctx.error(&e),
                                                    }
                                                });
                                            }>"Take over"</button>
                                        })}
                                    </div>
                                    <div class="draft-body" inner_html=if dr.body.trim().is_empty() { "…".to_string() } else { dr.body.clone() }></div>
                                    {(!dr.attachments.is_empty()).then(|| view! {
                                        <small class="muted">{format!("📎 {}", dr.attachments.iter().map(|a| a.name.clone()).collect::<Vec<_>>().join(", "))}</small>
                                    })}
                                </div>
                            }
                        }).collect_view()
                        })}
                    </div>
                }
            })}

            <div class="thread-content reply-zone">
                {move || match composer.get() {
                    Some(init) => view! {
                        <Composer init=init inline=true on_close=Callback::new(move |_| { close_composer(); load(); })
                            on_sent=Callback::new(move |archived: bool| if archived { leave_after_send.update(|n| *n += 1) })/>
                    }.into_any(),
                    None => view! {
                        <Show when=move || { detail.with(|d| d.is_some()) && role() >= Role::Drafter }>
                            <div class="reply-actions">
                                <button class="icon-text primary-outline" data-tip="Reply all (r)" on:click=move |_| reply(true)><i inner_html=icon("replyAll")></i><span>"Reply all"</span></button>
                                <button class="icon-text" data-tip="Reply to sender (Shift+R)" on:click=move |_| reply(false)><i inner_html=icon("reply")></i><span>"Reply"</span></button>
                                <button class="icon-text" data-tip="Forward (f)" on:click=move |_| forward()><i inner_html=icon("forward")></i><span>"Forward"</span></button>
                            </div>
                        </Show>
                    }.into_any(),
                }}
            </div>
        </section>
    }
}

/// Sizes a message iframe to its content (same-origin sandbox, no scripts).
/// A frame inside a collapsed message has no width yet, so it is measured
/// again when the message opens and when the window resizes.
#[cfg(feature = "hydrate")]
fn fit_frame(frame: &web_sys::HtmlIFrameElement) {
    use wasm_bindgen::JsCast;
    let el: &web_sys::HtmlElement = frame.unchecked_ref();
    if el.offset_width() == 0 {
        return;
    }
    if let Some(body) = frame.content_document().and_then(|d| d.body()) {
        // Shrink first so a frame that was measured too tall can get smaller.
        let _ = el.style().set_property("height", "40px");
        let h = body.scroll_height().max(40) + 16;
        let _ = el.style().set_property("height", &format!("{h}px"));
    }
}

fn resize_frame(ev: &leptos::ev::Event) {
    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::JsCast;
        if let Some(frame) = ev.target().and_then(|t| t.dyn_into::<web_sys::HtmlIFrameElement>().ok()) {
            fit_frame(&frame);
        }
    }
    #[cfg(not(feature = "hydrate"))]
    let _ = ev;
}

/// Re-measures the frames inside an element (a message that was opened) or,
/// with no element, every message frame on the page.
#[cfg(not(feature = "hydrate"))]
fn fit_frames(_root: Option<()>) {}

#[cfg(feature = "hydrate")]
fn fit_frames(root: Option<web_sys::Element>) {
    {
        use wasm_bindgen::JsCast;
        let list = match root {
            Some(r) => r.query_selector_all("iframe.mail-frame"),
            None => match web_sys::window().and_then(|w| w.document()) {
                Some(d) => d.query_selector_all("iframe.mail-frame"),
                None => return,
            },
        };
        if let Ok(list) = list {
            for i in 0..list.length() {
                if let Some(f) = list.item(i).and_then(|n| n.dyn_into::<web_sys::HtmlIFrameElement>().ok()) {
                    fit_frame(&f);
                }
            }
        }
    }
}

fn fit_frames_in(ev: &leptos::ev::Event) {
    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::JsCast;
        fit_frames(ev.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()));
    }
    #[cfg(not(feature = "hydrate"))]
    let _ = ev;
}

/// "+ Label": tick or untick any number of labels, or create a new one.
#[component]
fn LabelPicker(inbox_id: String, thread_id: String, have: Vec<String>, open: RwSignal<bool>) -> impl IntoView {
    let ctx = ctx();
    let filter = RwSignal::new(String::new());
    let have = RwSignal::new(have);
    let ids = StoredValue::new((inbox_id, thread_id));
    let toggle = move |label_id: String| {
        let (inbox, thread) = ids.get_value();
        let on = have.with_untracked(|h| h.contains(&label_id));
        have.update(|h| if on { h.retain(|x| *x != label_id) } else { h.push(label_id.clone()) });
        let action = if on { ThreadAction::RemoveLabel { label_id } } else { ThreadAction::AddLabel { label_id } };
        ctx.act(inbox, vec![thread], action);
    };
    let create = move || {
        let name = filter.get_untracked().trim().to_string();
        if name.is_empty() {
            return;
        }
        let (inbox, thread) = ids.get_value();
        let color = ctx.inbox(&inbox).map(|i| i.labels.len() as i32).unwrap_or(0);
        filter.set(String::new());
        spawn_local(async move {
            match api::post::<_, LabelInfo>(&format!("/inboxes/{}/labels", api::enc(&inbox)), &LabelInput { name, color }).await {
                Ok(l) => {
                    have.update(|h| h.push(l.id.clone()));
                    ctx.refresh_me();
                    ctx.act(inbox, vec![thread], ThreadAction::AddLabel { label_id: l.id });
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    let labels = move || {
        let f = filter.get().to_lowercase();
        ctx.inbox(&ids.get_value().0)
            .map(|i| i.labels)
            .unwrap_or_default()
            .into_iter()
            .filter(|l| f.is_empty() || l.name.to_lowercase().contains(&f))
            .collect::<Vec<_>>()
    };
    let exact = move || {
        let f = filter.get().trim().to_lowercase();
        f.is_empty() || ctx.inbox(&ids.get_value().0).map(|i| i.labels.iter().any(|l| l.name.to_lowercase() == f)).unwrap_or(true)
    };
    view! {
        <span class="label-picker">
            <button class="tag add-label" data-tip="Add or remove labels" on:click=move |_| open.update(|o| *o = !*o)>
                <i inner_html=icon("plus")></i>"Label"
            </button>
            <Show when=move || open.get()>
                <div class="menu-backdrop" on:click=move |_| open.set(false)></div>
                <div class="label-pop" on:keydown=move |ev| if ev.key() == "Escape" { open.set(false) }>
                    <input type="text" placeholder="Find or create a label" autofocus=true prop:value=move || filter.get()
                        on:input=move |ev| filter.set(event_target_value(&ev))
                        on:keydown=move |ev| if ev.key() == "Enter" { ev.prevent_default(); if !exact() { create(); } }/>
                    <div class="label-options">
                        {move || labels().into_iter().map(|l| {
                            let id = l.id.clone();
                            let id2 = l.id.clone();
                            view! {
                                <label class="label-option">
                                    <input type="checkbox" prop:checked=move || have.with(|h| h.contains(&id)) on:change=move |_| toggle(id2.clone())/>
                                    <span class="tag" style=label_style(l.color)>{l.name.clone()}</span>
                                </label>
                            }
                        }).collect_view()}
                    </div>
                    <Show when=move || !exact()>
                        <button class="menu-item" on:click=move |_| create()><i inner_html=icon("plus")></i>{move || format!("Create “{}”", filter.get().trim())}</button>
                    </Show>
                </div>
            </Show>
        </span>
    }
}

/// After the sender's name: a check when our mail server verified the From
/// domain (DMARC pass), a warning when the check failed.
fn sender_mark(m: &Message) -> Option<AnyView> {
    let domain = m.sender_domain.clone();
    match m.sender_auth.as_deref() {
        Some("pass") => {
            let tip = if m.sender_brand {
                format!("Verified sender: really from {domain}, with the logo {domain} publishes (BIMI)")
            } else {
                format!("Verified sender: really from {domain}")
            };
            Some(view! { <span class="sender-verified" title=tip.clone() aria-label=tip><i inner_html=icon("verified")></i></span> }.into_any())
        }
        Some("fail") => {
            let tip = format!("Not verified: this message says it is from {domain}, but it failed our check (DMARC). Be careful with links, attachments and payment requests.");
            Some(view! { <span class="sender-unverified" title=tip.clone() aria-label=tip><i inner_html=icon("alert")></i></span> }.into_any())
        }
        _ => None,
    }
}

/// Why the conversation is (or isn't) waiting for a reply, with a fix for a
/// wrong guess, and when Trash or Spam deletes it.
fn why_line(d: &ThreadDetail, can_correct: bool, reload: impl Fn() + Copy + Send + Sync + 'static) -> impl IntoView {
    let ctx = ctx();
    let slug = d.inbox_slug.clone();
    let correct = move |sender: String, kind: &'static str| {
        let slug = slug.clone();
        spawn_local(async move {
            let url = format!("/inboxes/{}/sender-kinds", api::enc(&slug));
            match api::put::<_, ActionResult>(&url, &SenderKindUpdate { sender, kind: kind.into() }).await {
                Ok(r) => {
                    ctx.toast(r.message, None);
                    ctx.bump_mail();
                    reload();
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    let fix = d.last_sender.clone().filter(|_| can_correct).and_then(|sender| {
        let (label, kind) = match d.badge? {
            ThreadBadge::Automatic => ("It's from a person", "human"),
            ThreadBadge::NeedsReply | ThreadBadge::NoReplyNeeded => ("Mark the sender as automatic", "auto"),
            _ => return None,
        };
        let tip = format!("All mail from {sender} in this mailbox counts as {}", if kind == "human" { "from a person" } else { "automatic" });
        let correct = correct.clone();
        Some(view! { <button class="link small" title=tip on:click=move |_| correct(sender.clone(), kind)>{label}</button> })
    });
    let badge = d.badge.map(|b| view! {
        <p class="thread-why">
            <span class=format!("mail-badge {}", crate::mailbox::badge_class(b))>{b.label()}</span>
            <span class="muted small">{b.explain()}</span>
            {fix}
        </p>
    });
    let deletes = d.deletes_at.map(|at| view! {
        <p class="thread-why">
            <span class="mail-badge deletes">{crate::mailbox::deletes_label(at)}</span>
            <span class="muted small">{crate::mailbox::deletes_title(at, d.retained_until)}</span>
        </p>
    });
    view! { {badge} {deletes} }
}

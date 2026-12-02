//! One conversation: messages, live presence, shared drafts and replies.

use crate::api;
use crate::compose::Composer;
use crate::state::{ctx, label_style, Cmd, ComposeInit};
use crate::util::{self, icon};
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::hooks::{use_navigate, use_params_map};
use poposta_api_types::*;

fn frame_doc(html: &str) -> String {
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline'; font-src 'self'"><base target="_blank"><style>html,body{{margin:0;padding:0;background:transparent}}body{{font:14px/1.55 Inter,-apple-system,"Segoe UI",sans-serif;color:#24242a;overflow-wrap:anywhere;padding:12px 14px}}img{{max-width:100%;height:auto}}a{{color:#5746a3}}blockquote{{margin:0 0 0 .8ex;border-left:2px solid #ddd;padding-left:1ex;color:#555}}table{{max-width:100%}}</style></head><body>{html}</body></html>"#
    )
}

#[component]
pub fn ThreadPage() -> impl IntoView {
    let ctx = ctx();
    let params = use_params_map();
    let navigate = use_navigate();
    let inbox_slug = Memo::new(move |_| params.read().get("inbox").unwrap_or_default());
    let thread_id = Memo::new(move |_| params.read().get("thread").unwrap_or_default());

    let detail = RwSignal::new(None::<ThreadDetail>);
    let error = RwSignal::new(None::<String>);
    let show_images = RwSignal::new(false);
    let composer = RwSignal::new(None::<ComposeInit>);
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
    // loaded), unless I just closed it.
    let dismissed = RwSignal::new(std::collections::HashSet::<String>::new());
    Effect::new(move |_| {
        let Some(me) = ctx.me.with(|m| m.as_ref().map(|m| m.user.id.clone())) else { return };
        if composer.with(|c| c.is_some()) {
            return;
        }
        let Some(d) = detail.get() else { return };
        if let Some(mine) = d.drafts.iter().find(|x| x.editor.id == me && !dismissed.with_untracked(|s| s.contains(&x.id))) {
            let mut init = ComposeInit::from_draft(mine);
            init.seen_latest = d.messages.last().map(|m| m.id.clone());
            composer.set(Some(init));
        }
    });
    let close_composer = move || {
        let me = ctx.me_id();
        detail.with_untracked(|d| {
            if let Some(d) = d {
                dismissed.update(|s| s.extend(d.drafts.iter().filter(|x| x.editor.id == me).map(|x| x.id.clone())));
            }
        });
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
        util::scroll_top();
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
    let back_href = move || ctx.last_list.get().unwrap_or_else(|| format!("/i/{}/inbox", inbox_slug.get()));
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
                    navigate(&format!("/i/{slug}/t/{tid}"), Default::default());
                }
            }
        }
    };

    let reply = move |all: bool| {
        let Some(d) = detail.get_untracked() else { return };
        if role() < Role::Agent {
            ctx.toast("Viewers can read but not reply", None);
            return;
        }
        let r = if all { d.reply_all.clone() } else { d.reply_sender.clone() };
        composer.set(Some(ComposeInit {
            inbox_id: d.inbox_id.clone(),
            thread_id: Some(d.thread_id.clone()),
            in_reply_to: r.in_reply_to.clone(),
            from: r.from_address.clone(),
            to: r.to.join(", "),
            cc: r.cc.join(", "),
            subject: r.subject.clone(),
            seen_latest: d.messages.last().map(|m| m.id.clone()),
            quote: d.messages.last().map(|m| {
                format!(
                    "<div class=\"quote\">On {}, {} wrote:<blockquote>{}</blockquote></div>",
                    poposta_core::display::escape_html(&util::full_time(m.received_at)),
                    poposta_core::display::escape_html(&format!("{} <{}>", m.from.display(), m.from.email)),
                    util::text_html(m.text.trim())
                )
            }),
            ..Default::default()
        }));
        util::after(80, || util::focus("compose-body"));
    };
    let forward = move || {
        let Some(d) = detail.get_untracked() else { return };
        if role() < Role::Agent {
            return;
        }
        let Some(m) = d.messages.last().cloned() else { return };
        let to: Vec<String> = m.to.iter().map(|a| a.email.clone()).collect();
        let e = poposta_core::display::escape_html;
        let quote = format!(
            "<div class=\"quote\">---------- Forwarded message ---------<br>From: {} &lt;{}&gt;<br>Date: {}<br>Subject: {}<br>To: {}<br><br>{}</div>",
            e(&m.from.display()), e(&m.from.email), e(&util::full_time(m.received_at)), e(&m.subject), e(&to.join(", ")),
            util::text_html(m.text.trim())
        );
        composer.set(Some(ComposeInit {
            inbox_id: d.inbox_id.clone(),
            thread_id: Some(d.thread_id.clone()),
            in_reply_to: Some(m.id.clone()),
            from: d.reply_all.from_address.clone(),
            subject: poposta_core::display::forward_subject(&m.subject),
            quote: Some(quote),
            seen_latest: Some(m.id.clone()),
            ..Default::default()
        }));
        util::after(50, || util::focus("compose-to"));
    };

    // Keyboard commands.
    {
        let go_back = go_back.clone();
        let step = step.clone();
        Effect::new(move |seen: Option<u64>| {
            let (n, cmd) = ctx.command.get();
            if seen.is_none() || seen == Some(n) {
                return n;
            }
            let Some(d) = detail.get_untracked() else { return n };
            match cmd {
                Some(Cmd::Back) => go_back(),
                Some(Cmd::Next) => step(1),
                Some(Cmd::Prev) => step(-1),
                Some(Cmd::ReplyAll) => reply(true),
                Some(Cmd::ReplySender) => reply(false),
                Some(Cmd::Forward) => forward(),
                Some(Cmd::Archive) if role() >= Role::Agent => {
                    act(if d.in_inbox { ThreadAction::Archive } else { ThreadAction::MoveToInbox });
                    go_back();
                }
                Some(Cmd::MarkUnread) => {
                    act(ThreadAction::Unread);
                    go_back();
                }
                Some(Cmd::MarkRead) => act(ThreadAction::Read),
                Some(Cmd::Star) if role() >= Role::Agent => act(if d.starred { ThreadAction::Unstar } else { ThreadAction::Star }),
                Some(Cmd::Trash) if role() >= Role::Agent => {
                    act(ThreadAction::Trash);
                    go_back();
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
    let after_action = go_back.clone();
    let after_action2 = go_back.clone();
    let after_action3 = go_back.clone();
    let step_prev = step.clone();
    let step_next = step.clone();

    view! {
        <section id="conversation">
            <div class="thread-toolbar">
                <div>
                    <button class="icon-text" title="Back (u)" on:click=move |_| back_btn()><i inner_html=icon("back")></i><span>"Back"</span></button>
                    <Show when=move || { role() >= Role::Agent && detail.with(|d| d.is_some()) }>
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
                                        view! { <button class="icon-text" title="Archive (e)" on:click=move |_| { act(ThreadAction::Archive); a1(); }><i inner_html=icon("archive")></i><span>"Archive"</span></button> }.into_any()
                                    } else {
                                        view! { <button class="icon-text" on:click=move |_| { act(ThreadAction::MoveToInbox); a1(); }><i inner_html=icon("inbox")></i><span>"Move to Inbox"</span></button> }.into_any()
                                    }}
                                    {(!d.in_spam && !d.in_trash).then(|| view! {
                                        <button class="icon" title="Report spam" aria-label="Report spam" on:click=move |_| { act(ThreadAction::Spam); a2(); }><i inner_html=icon("spam")></i></button>
                                    })}
                                    {(!d.in_trash).then(|| view! {
                                        <button class="icon" title="Move to Trash (#)" aria-label="Move to Trash" on:click=move |_| { act(ThreadAction::Trash); a3(); }><i inner_html=icon("trash")></i></button>
                                    })}
                                }
                            }
                        }
                    </Show>
                    <button class="icon-text" title="Mark unread (Shift+U)" on:click={
                        let gb = go_back.clone();
                        move |_| { act(ThreadAction::Unread); gb(); }
                    }><i inner_html=icon("mail")></i><span>"Mark unread"</span></button>
                    <Show when=move || { role() >= Role::Agent }>
                        <button class="icon star" class:on=move || detail.with(|d| d.as_ref().map(|d| d.starred).unwrap_or(false)) title="Star (s)" aria-label="Star"
                            on:click=move |_| if let Some(d) = detail.get_untracked() { act(if d.starred { ThreadAction::Unstar } else { ThreadAction::Star }) }>
                            <i inner_html=icon("star")></i>
                        </button>
                        <label class="thread-label">
                            <i inner_html=icon("tag")></i>
                            <select aria-label="Add label" on:change=move |ev| {
                                let v = event_target_value(&ev);
                                if !v.is_empty() { act(ThreadAction::AddLabel { label_id: v }); }
                            }>
                                <option value="" selected=true>"Add label…"</option>
                                {move || detail.get().map(|d| {
                                    let have = d.labels.clone();
                                    ctx.inbox(&d.inbox_id).map(|i| i.labels).unwrap_or_default().into_iter()
                                        .filter(|l| !have.contains(&l.id))
                                        .map(|l| view! { <option value=l.id.clone()>{l.name.clone()}</option> }).collect_view()
                                })}
                            </select>
                        </label>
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
                    <span class="thread-position">{move || match position() { (Some(i), n) => format!("{} of {n}", i + 1), _ => String::new() }}</span>
                    <button class="icon" aria-label="Previous conversation (k)" prop:disabled=move || !matches!(position(), (Some(i), _) if i > 0)
                        on:click=move |_| step_prev(-1)><i inner_html=icon("left")></i></button>
                    <button class="icon" aria-label="Next conversation (j)" prop:disabled=move || !matches!(position(), (Some(i), n) if i + 1 < n)
                        on:click=move |_| step_next(1)><i inner_html=icon("chevron")></i></button>
                </div>
            </div>

            {move || error.get().map(|e| view! { <div class="empty">{e}</div> })}
            {move || detail.with(|d| d.is_none() && error.with(|e| e.is_none())).then(|| view! { <div class="empty">"Loading conversation…"</div> })}

            {move || detail.get().map(|d| {
                let labels = labels_of(&d);
                let removable = role() >= Role::Agent;
                let count = d.messages.len();
                let has_remote = d.messages.iter().any(|m| m.has_remote_images);
                let me_id = ctx.me.with(|m| m.as_ref().map(|m| m.user.id.clone()).unwrap_or_default());
                let others_drafts: Vec<DraftInfo> = d.drafts.iter().filter(|x| x.editor.id != me_id).cloned().collect();
                let seen_by = d.seen_by.clone();
                let assignee = d.assignee.clone();
                let inbox_id = d.inbox_id.clone();
                view! {
                    <div class="thread-content">
                        <div class="thread-heading">
                            <h1 id="thread-subject" tabindex="-1">{poposta_core::display::base_subject(&d.subject)}</h1>
                            {labels.into_iter().map(|l| {
                                let id = l.id.clone();
                                view! {
                                    <span class="tag" style=label_style(l.color)>{l.name.clone()}
                                        {removable.then(|| view! { <button class="tag-x" aria-label="Remove label" on:click=move |_| act(ThreadAction::RemoveLabel { label_id: id.clone() })>"×"</button> })}
                                    </span>
                                }
                            }).collect_view()}
                            {assignee.map(|a| view! { <span class="assignee"><span class=format!("avatar mini av-{}", a.color)>{a.initials.clone()}</span>{format!("Assigned to {}", a.name)}</span> })}
                        </div>
                        <div class="live-row">
                            {move || {
                                let p = presence();
                                (!p.is_empty()).then(|| view! {
                                    <span class="stack">{p.iter().map(|e| view! {
                                        <span class=format!("avatar av-{}", e.person.color) class:typing=e.activity == Activity::Typing
                                            title=format!("{} is {}", e.person.name, match e.activity { Activity::Viewing => "viewing", Activity::Replying => "replying", Activity::Typing => "typing" })>
                                            {e.person.initials.clone()}
                                        </span>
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
                        {(has_remote && !show_images.get_untracked()).then(|| view! {
                            <div class="notice">"Remote images are hidden to protect your privacy. "
                                <button class="link" on:click=move |_| show_images.set(true)>"Show images"</button>
                            </div>
                        })}
                        {d.messages.into_iter().enumerate().map(|(i, m)| {
                            let open = i + 1 == count || m.unread;
                            let doc = frame_doc(&m.html);
                            let to_line: Vec<String> = m.to.iter().map(|a| a.email.clone()).collect();
                            let cc_line: Vec<String> = m.cc.iter().map(|a| a.email.clone()).collect();
                            let initials = poposta_core::display::initials(&m.from.display());
                            let color = poposta_core::display::avatar_color(&m.from.email);
                            view! {
                                <details class="thread-item" open=open>
                                    <summary>
                                        <span class=format!("avatar av-{color}")>{initials}</span>
                                        <span class="thread-person">
                                            <b>{m.from.display()}{m.unread.then(|| view! { <span class="unread-dot" title="Unread"></span> })}</b>
                                            <small>{m.preview.clone()}</small>
                                        </span>
                                        <time>{util::full_time(m.received_at)}</time>
                                        <i inner_html=icon("chevron")></i>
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
                                                    view! {
                                                        <a class="attachment" href=dl rel="external" download=a.name.clone()>
                                                            {if a.is_image {
                                                                view! { <img src=a.url.clone() alt=a.name.clone() loading="lazy"/> }.into_any()
                                                            } else {
                                                                view! { <i inner_html=icon("file")></i> }.into_any()
                                                            }}
                                                            <span><b>{a.name.clone()}</b><small>{util::human_size(a.size)}</small></span>
                                                        </a>
                                                    }
                                                }).collect_view()}
                                            </div>
                                        })}
                                    </div>
                                </details>
                            }
                        }).collect_view()}

                        {others_drafts.into_iter().map(|dr| {
                            let id = dr.id.clone();
                            let can_take = role() >= Role::Agent;
                            let iid = inbox_id.clone();
                            view! {
                                <div class="draft-preview">
                                    <div class="draft-head">
                                        <span class=format!("avatar mini av-{}", dr.editor.color)>{dr.editor.initials.clone()}</span>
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
                        }).collect_view()}
                    </div>
                }
            })}

            <div class="thread-content reply-zone">
                {move || match composer.get() {
                    Some(init) => view! {
                        <Composer init=init inline=true on_close=Callback::new(move |_| { close_composer(); load(); })/>
                    }.into_any(),
                    None => view! {
                        <Show when=move || { detail.with(|d| d.is_some()) && role() >= Role::Agent }>
                            <div class="reply-actions">
                                <button class="icon-text primary-outline" title="Reply all (r)" on:click=move |_| reply(true)><i inner_html=icon("replyAll")></i><span>"Reply all"</span></button>
                                <button class="icon-text" title="Reply to sender (Shift+R)" on:click=move |_| reply(false)><i inner_html=icon("reply")></i><span>"Reply"</span></button>
                                <button class="icon-text" title="Forward (f)" on:click=move |_| forward()><i inner_html=icon("forward")></i><span>"Forward"</span></button>
                            </div>
                        </Show>
                    }.into_any(),
                }}
            </div>
        </section>
    }
}

/// Sizes a message iframe to its content (same-origin sandbox, no scripts).
fn resize_frame(ev: &leptos::ev::Event) {
    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::JsCast;
        let Some(frame) = ev.target().and_then(|t| t.dyn_into::<web_sys::HtmlIFrameElement>().ok()) else { return };
        if let Some(doc) = frame.content_document() {
            if let Some(body) = doc.body() {
                let h = body.scroll_height().max(40) + 16;
                let _ = web_sys::HtmlElement::style(&frame).set_property("height", &format!("{h}px"));
            }
        }
    }
    #[cfg(not(feature = "hydrate"))]
    let _ = ev;
}

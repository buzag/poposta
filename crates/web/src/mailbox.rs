//! Thread list for a folder, a label or a search.

use crate::api;
use crate::state::{ctx, label_style, Cmd, ComposeInit};
use crate::util::{self, icon};
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::hooks::{use_location, use_navigate, use_params_map, use_query_map};
use poposta_api_types::*;
use std::collections::HashSet;

#[derive(Clone, PartialEq, Debug)]
struct View {
    inbox: String,
    folder: Option<Folder>,
    label: Option<String>,
    search: Option<String>,
    offset: i64,
}

impl View {
    fn url(&self) -> String {
        if let Some(q) = &self.search {
            return format!("/search?inbox={}&q={}&cursor={}", api::enc(&self.inbox), api::enc(q), self.offset);
        }
        let mut u = format!("/threads?inbox={}&cursor={}", api::enc(&self.inbox), self.offset);
        if let Some(l) = &self.label {
            u.push_str(&format!("&label={}", api::enc(l)));
        } else if let Some(f) = self.folder {
            u.push_str(&format!("&folder={}", f.as_str()));
        }
        u
    }
}

fn key(t: &ThreadSummary) -> String {
    format!("{}|{}", t.inbox_id, t.thread_id)
}

#[component]
pub fn MailboxPage() -> impl IntoView {
    let ctx = ctx();
    let params = use_params_map();
    let query = use_query_map();
    let location = use_location();
    let pathname = location.pathname;
    let search_str = location.search;
    let navigate = use_navigate();

    let offset = RwSignal::new(0i64);
    let view_key = Memo::new(move |_| {
        let p = params.read();
        let inbox = p.get("inbox").unwrap_or_else(|| "all".into());
        let path = pathname.get();
        let search = path.ends_with("/search").then(|| query.read().get("q").unwrap_or_default());
        let label = p.get("label");
        let folder = if search.is_some() || label.is_some() {
            None
        } else {
            Some(p.get("folder").as_deref().and_then(Folder::parse).unwrap_or(Folder::Inbox))
        };
        View { inbox, folder, label, search, offset: offset.get() }
    });
    // Reset paging when the view changes.
    Effect::new(move |prev: Option<(String, Option<Folder>, Option<String>, Option<String>)>| {
        let v = view_key.get_untracked();
        let k = (params.read().get("inbox").unwrap_or_default(), v.folder, params.read().get("label"), query.read().get("q"));
        let _ = pathname.get();
        if prev.is_some() && prev.as_ref() != Some(&k) {
            offset.set(0);
        }
        k
    });

    let page = RwSignal::new(None::<ThreadPage>);
    let error = RwSignal::new(None::<String>);
    let selected = RwSignal::new(HashSet::<String>::new());
    let cursor = RwSignal::new(0usize);
    let pending_new = RwSignal::new(0usize);
    let last_loaded = StoredValue::new(None::<View>);
    let force = RwSignal::new(0u64);

    let load = move |v: View| {
        spawn_local(async move {
            match api::get::<ThreadPage>(&v.url()).await {
                Ok(p) => {
                    // Keep the reader's place: only reset the cursor on a new view.
                    if last_loaded.get_value().as_ref() != Some(&v) {
                        cursor.set(0);
                        selected.set(HashSet::new());
                    }
                    ctx.thread_order.set(p.threads.iter().map(|t| (t.inbox_slug.clone(), t.thread_id.clone())).collect());
                    page.set(Some(p));
                    error.set(None);
                    last_loaded.set_value(Some(v));
                    pending_new.set(0);
                }
                Err(e) => error.set(Some(e.message)),
            }
        });
    };

    Effect::new(move |_| {
        let v = view_key.get();
        let _ = force.get();
        let version = ctx.mail_version.get();
        let _ = version;
        let same_view = last_loaded.get_value().as_ref() == Some(&v);
        if same_view && util::scroll_y() > 160.0 {
            // New mail appears on its own only when it won't move what you're reading.
            let new_count = ctx.last_change.get_untracked().map(|c| c.2.len()).unwrap_or(0);
            if new_count > 0 {
                pending_new.update(|n| *n += new_count);
                return;
            }
        }
        load(v);
    });

    // Remember where Back should go.
    Effect::new(move |_| {
        let path = pathname.get();
        let search = search_str.get();
        // This effect can run once more while navigating into a thread; never
        // record a thread URL as the list to go back to.
        if path.contains("/t/") || path.starts_with("/admin") {
            return;
        }
        ctx.last_list.set(Some(if search.is_empty() { path } else { format!("{path}?{}", search.trim_start_matches('?')) }));
    });

    let threads = move || page.with(|p| p.as_ref().map(|p| p.threads.clone()).unwrap_or_default());
    let role_in = move |inbox_id: &str| ctx.inbox(inbox_id).map(|i| i.role).unwrap_or(Role::Viewer);

    let open = {
        let navigate = navigate.clone();
        move |t: &ThreadSummary| {
            if let Some(draft_id) = t.thread_id.strip_prefix("draft:") {
                let id = draft_id.to_string();
                spawn_local(async move {
                    match api::get::<DraftInfo>(&format!("/drafts/{id}")).await {
                        Ok(d) => {
                            let mut init = ComposeInit::from_draft(&d);
                            if d.editor.id != ctx.me_id() {
                                init.read_only_editor = Some(d.editor.clone());
                            }
                            ctx.compose.set(Some(init));
                        }
                        Err(e) => ctx.error(&e),
                    }
                });
                return;
            }
            navigate(&format!("/i/{}/t/{}", t.inbox_slug, t.thread_id), Default::default());
        }
    };

    // Apply an action to the selection (or the cursor row), grouped per inbox.
    let act_on = move |action: ThreadAction, only_cursor: bool| {
        let list = threads();
        let sel = selected.get_untracked();
        let targets: Vec<ThreadSummary> = if !only_cursor && !sel.is_empty() {
            list.into_iter().filter(|t| sel.contains(&key(t))).collect()
        } else {
            list.get(cursor.get_untracked()).cloned().into_iter().collect()
        };
        let mut by_inbox: Vec<(String, Vec<String>)> = Vec::new();
        for t in targets.into_iter().filter(|t| !t.thread_id.starts_with("draft:")) {
            match by_inbox.iter_mut().find(|(i, _)| *i == t.inbox_id) {
                Some((_, v)) => v.push(t.thread_id),
                None => by_inbox.push((t.inbox_id, vec![t.thread_id])),
            }
        }
        for (inbox, ids) in by_inbox {
            ctx.act(inbox, ids, action.clone());
        }
        selected.set(HashSet::new());
    };

    // Keyboard commands.
    {
        let open = open.clone();
        Effect::new(move |seen: Option<u64>| {
            let (n, cmd) = ctx.command.get();
            if seen.is_none() || seen == Some(n) {
                return n;
            }
            let count = threads().len();
            match cmd {
                Some(Cmd::Next) if count > 0 => {
                    cursor.update(|c| *c = (*c + 1).min(count - 1));
                    util::scroll_into_view(&format!("row-{}", cursor.get_untracked()));
                }
                Some(Cmd::Prev) => {
                    cursor.update(|c| *c = c.saturating_sub(1));
                    util::scroll_into_view(&format!("row-{}", cursor.get_untracked()));
                }
                Some(Cmd::Open) => {
                    if let Some(t) = threads().get(cursor.get_untracked()) {
                        open(t);
                    }
                }
                Some(Cmd::Select) => {
                    if let Some(t) = threads().get(cursor.get_untracked()) {
                        let k = key(t);
                        selected.update(|s| {
                            if !s.remove(&k) {
                                s.insert(k);
                            }
                        });
                    }
                }
                Some(Cmd::Archive) => act_on(ThreadAction::Archive, false),
                Some(Cmd::MarkRead) => act_on(ThreadAction::Read, false),
                Some(Cmd::MarkUnread) => act_on(ThreadAction::Unread, false),
                Some(Cmd::Trash) => act_on(ThreadAction::Trash, false),
                Some(Cmd::Star) => {
                    if let Some(t) = threads().get(cursor.get_untracked()) {
                        let a = if t.starred { ThreadAction::Unstar } else { ThreadAction::Star };
                        act_on(a, true);
                    }
                }
                _ => {}
            }
            n
        });
    }

    let all_checked = move || {
        let t = threads();
        !t.is_empty() && selected.with(|s| t.iter().all(|x| s.contains(&key(x))))
    };
    let folder = move || view_key.with(|v| v.folder);
    let is_search = move || view_key.with(|v| v.search.is_some());
    let single_inbox = move || view_key.with(|v| v.inbox != "all");
    let heading = move || {
        let v = view_key.get();
        if let Some(q) = v.search {
            return format!("Search results for “{q}”");
        }
        if let Some(l) = v.label {
            return ctx
                .inbox(&v.inbox)
                .and_then(|i| i.labels.into_iter().find(|x| x.id == l || x.name.eq_ignore_ascii_case(&l)).map(|x| x.name))
                .unwrap_or(l);
        }
        v.folder.map(|f| f.label().to_string()).unwrap_or_default()
    };
    let range = move || {
        page.with(|p| match p {
            Some(p) if p.total > 0 => {
                let start = offset.get() + 1;
                format!("{}–{} of {}", start, offset.get() + p.threads.len() as i64, p.total)
            }
            Some(_) => String::new(),
            None => "Loading…".into(),
        })
    };
    let label_info = move |inbox_id: &str, label: &str| -> Option<LabelInfo> {
        ctx.inbox(inbox_id).and_then(|i| i.labels.into_iter().find(|l| l.id == label))
    };

    let open_row = open.clone();
    view! {
        <section id="mailbox" aria-label=heading>
            <div class="mail-controls">
                <div class="toolbar">
                    <input type="checkbox" aria-label="Select all" prop:checked=all_checked
                        on:change=move |ev| {
                            let on = event_target_checked(&ev);
                            let keys: Vec<String> = threads().iter().map(key).collect();
                            selected.update(|s| if on { s.extend(keys) } else { s.clear() });
                        }/>
                    <button class="icon" data-tip="Refresh" aria-label="Refresh" on:click=move |_| force.update(|f| *f += 1)><i inner_html=icon("refresh")></i></button>
                    <Show when=move || !selected.with(|s| s.is_empty())>
                        <span class="toolbar-separator"></span>
                        {move || match folder() {
                            Some(Folder::Trash) => view! {
                                <button class="icon-text" on:click=move |_| act_on(ThreadAction::Untrash, false)><i inner_html=icon("inbox")></i>"Restore"</button>
                                <button class="icon-text danger" on:click=move |_| ctx.ask("Delete forever?", "The selected conversations are deleted for everyone in this mailbox. This cannot be undone.", "Delete forever", move || act_on(ThreadAction::DeleteForever, false))>"Delete forever"</button>
                            }.into_any(),
                            Some(Folder::Spam) => view! {
                                <button class="icon-text" on:click=move |_| act_on(ThreadAction::NotSpam, false)><i inner_html=icon("inbox")></i>"Not spam"</button>
                                <button class="icon-text danger" on:click=move |_| ctx.ask("Delete forever?", "The selected conversations are deleted for everyone in this mailbox. This cannot be undone.", "Delete forever", move || act_on(ThreadAction::DeleteForever, false))>"Delete forever"</button>
                            }.into_any(),
                            Some(Folder::Inbox) => view! {
                                <button class="icon" data-tip="Archive (e)" aria-label="Archive" on:click=move |_| act_on(ThreadAction::Archive, false)><i inner_html=icon("archive")></i></button>
                                <button class="icon" data-tip="Spam" aria-label="Report spam" on:click=move |_| act_on(ThreadAction::Spam, false)><i inner_html=icon("spam")></i></button>
                                <button class="icon" data-tip="Trash (#)" aria-label="Move to Trash" on:click=move |_| act_on(ThreadAction::Trash, false)><i inner_html=icon("trash")></i></button>
                            }.into_any(),
                            _ => view! {
                                <button class="icon" data-tip="Move to Inbox" aria-label="Move to Inbox" on:click=move |_| act_on(ThreadAction::MoveToInbox, false)><i inner_html=icon("inbox")></i></button>
                                <button class="icon" data-tip="Trash (#)" aria-label="Move to Trash" on:click=move |_| act_on(ThreadAction::Trash, false)><i inner_html=icon("trash")></i></button>
                            }.into_any(),
                        }}
                        <button class="icon" data-tip="Mark as read (Shift+I)" aria-label="Mark as read" on:click=move |_| act_on(ThreadAction::Read, false)><i inner_html=icon("mail")></i></button>
                        <button class="icon-text" data-tip="Mark as unread (Shift+U)" on:click=move |_| act_on(ThreadAction::Unread, false)>"Unread"</button>
                        <span class="selection">{move || format!("{} selected", selected.with(|s| s.len()))}</span>
                    </Show>
                    <Show when=move || selected.with(|s| s.is_empty()) && folder() == Some(Folder::Inbox) && single_inbox()>
                        <button class="icon-text" on:click=move |_| {
                            let inbox = view_key.with_untracked(|v| v.inbox.clone());
                            let Some(info) = ctx.inbox(&inbox) else { return };
                            spawn_local(async move {
                                match api::post::<_, ActionResult>("/read-all", &MarkAllReadRequest { inbox_id: info.id }).await {
                                    Ok(r) => { ctx.toast(r.message, None); ctx.bump_mail(); ctx.refresh_me(); }
                                    Err(e) => ctx.error(&e),
                                }
                            });
                        }>"Mark all as read"</button>
                    </Show>
                </div>
                <div class="toolbar">
                    <span class="list-heading">{heading}</span>
                    <span id="range">{range}</span>
                    <button class="icon" aria-label="Newer" data-tip="Newer page" prop:disabled=move || offset.get() == 0
                        on:click=move |_| offset.update(|o| *o = (*o - 100).max(0))><i inner_html=icon("left")></i></button>
                    <button class="icon" aria-label="Older" data-tip="Older page" prop:disabled=move || page.with(|p| p.as_ref().and_then(|p| p.next_cursor.clone()).is_none())
                        on:click=move |_| offset.update(|o| *o += 100)><i inner_html=icon("chevron")></i></button>
                </div>
            </div>
            <Show when=move || { pending_new.get() > 0 }>
                <button class="new-pill" on:click=move |_| { util::scroll_top(); force.update(|f| *f += 1); }>
                    {move || { let n = pending_new.get(); format!("{n} new conversation{}", if n == 1 { "" } else { "s" }) }}
                </button>
            </Show>
            {move || error.get().map(|e| view! { <div class="empty">{e}</div> })}
            <div id="message-list">
                {move || {
                    let list = threads();
                    if page.with(|p| p.is_some()) && list.is_empty() {
                        let msg = if is_search() { "No conversations match your search." } else { "No conversations here." };
                        return view! { <div class="empty">{msg}</div> }.into_any();
                    }
                    let open_row = open_row.clone();
                    list.into_iter().enumerate().map(move |(i, t)| {
                        let k = key(&t);
                        let k2 = k.clone();
                        let k3 = k.clone();
                        let t_open = t.clone();
                        let t_star = t.clone();
                        let open_row = open_row.clone();
                        let can_organize = role_in(&t.inbox_id) >= Role::Agent;
                        let inbox_id = t.inbox_id.clone();
                        let thread_id = t.thread_id.clone();
                        let server_active = t.active.clone();
                        let replying = move || {
                            let live = ctx.active_on(&inbox_id, &thread_id).unwrap_or_else(|| server_active.clone());
                            util::presence_text(&live)
                        };
                        let senders = if t.senders.len() > 2 {
                            format!("{} … {} ({})", t.senders[0], t.senders[t.senders.len() - 1], t.message_count)
                        } else if t.message_count > 1 {
                            format!("{} ({})", t.senders.join(", "), t.message_count)
                        } else {
                            t.senders.join(", ")
                        };
                        let sender_line = match &t.sent_to { Some(to) => format!("To: {to}"), None => senders };
                        let labels: Vec<LabelInfo> = t.labels.iter().filter_map(|l| label_info(&t.inbox_id, l)).collect();
                        let show_inbox = !single_inbox();
                        view! {
                            <article class="message" class:unread=t.unread class:cursor=move || cursor.get() == i
                                class:checked=move || selected.with(|s| s.contains(&k))
                                id=format!("row-{i}") tabindex="0" aria-label=t.subject.clone()
                                on:click=move |_| { cursor.set(i); open_row(&t_open); }>
                                <input type="checkbox" aria-label="Select conversation" prop:checked=move || selected.with(|s| s.contains(&k2))
                                    on:click=|ev| ev.stop_propagation()
                                    on:change=move |ev| {
                                        let on = event_target_checked(&ev);
                                        let k = k3.clone();
                                        selected.update(|s| { if on { s.insert(k); } else { s.remove(&k); } });
                                    }/>
                                <button class="icon star" class:on=t.starred aria-label="Star" aria-pressed=t.starred.to_string() prop:disabled=!can_organize
                                    on:click=move |ev| {
                                        ev.stop_propagation();
                                        let a = if t_star.starred { ThreadAction::Unstar } else { ThreadAction::Star };
                                        ctx.act(t_star.inbox_id.clone(), vec![t_star.thread_id.clone()], a);
                                    }><i inner_html=icon("star")></i></button>
                                <div class="sender">
                                    <span class=format!("avatar av-{}", t.sender_color)>{t.sender_initials.clone()}</span>
                                    <span>{sender_line}</span>
                                </div>
                                <div class="summary">
                                    {move || replying().map(|r| view! { <span class="replying">{r}" · "</span> })}
                                    <strong>{t.subject.clone()}</strong>
                                    <span class="snippet">{format!(" · {}", t.snippet)}</span>
                                </div>
                                <div class="tag-wrap">
                                    {show_inbox.then(|| view! { <span class="tag inbox-tag">{t.inbox_slug.clone()}</span> })}
                                    {labels.into_iter().take(2).map(|l| view! { <span class="tag" style=label_style(l.color)>{l.name}</span> }).collect_view()}
                                    {t.has_attachment.then(|| view! { <i class="clip" inner_html=icon("clip")></i> })}
                                    {t.assignee.clone().map(|a| view! { <span class=format!("avatar mini av-{}", a.color) title=format!("Assigned to {}", a.name)>{a.initials}</span> })}
                                </div>
                                <time>{util::list_time(t.latest_at)}</time>
                            </article>
                        }
                    }).collect_view().into_any()
                }}
            </div>
        </section>
    }
}

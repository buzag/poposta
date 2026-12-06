//! Thread list for a folder, a label or a search.

use crate::api;
use crate::compose::Composer;
use crate::state::{ctx, label_style, Cmd, ComposeInit};
use crate::thread::ThreadView;
use crate::ui::MailboxChip;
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
    // Reading pane: the open conversation is ?open=<mailbox>/<thread>.
    let pane = move || ctx.reading.get() == "pane";
    let open_param = Memo::new(move |_| query.read().get("open").filter(|o| o.contains('/')));
    let open_slug = Signal::derive(move || open_param.get().and_then(|o| o.split_once('/').map(|(a, _)| a.to_string())).unwrap_or_default());
    let open_thread = Signal::derive(move || open_param.get().and_then(|o| o.split_once('/').map(|(_, b)| b.to_string())).unwrap_or_default());
    let pane_open = move || pane() && open_param.get().is_some();
    // A draft open in the pane (its row id is "draft:<id>").
    let open_draft = Memo::new(move |_| open_thread.get().strip_prefix("draft:").map(String::from));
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
        ctx.last_list.set(Some(util::with_param(&path, &search, "open", None)));
    });

    let threads = move || page.with(|p| p.as_ref().map(|p| p.threads.clone()).unwrap_or_default());
    let role_in = move |inbox_id: &str| ctx.inbox(inbox_id).map(|i| i.role).unwrap_or(Role::Viewer);

    let open = {
        let navigate = navigate.clone();
        move |t: &ThreadSummary| {
            if let Some(draft_id) = t.thread_id.strip_prefix("draft:") {
                let id = draft_id.to_string();
                // Already open in the New message window: just go back to it.
                let open_now = ctx.compose.with_untracked(|c| c.as_ref().and_then(|c| c.draft_id.clone()));
                if open_now.as_deref() == Some(id.as_str()) {
                    util::focus("compose-body");
                    return;
                }
                // With the reading pane on, the draft opens there, beside the list.
                if ctx.reading.get_untracked() == "pane" {
                    let target = util::with_param(&pathname.get_untracked(), &search_str.get_untracked(), "open", Some(&format!("{}/{}", t.inbox_slug, t.thread_id)));
                    navigate(&target, Default::default());
                    return;
                }
                // Another draft already in the small window: keep it small.
                let windowed = ctx.compose.with_untracked(|c| c.is_some());
                spawn_local(async move {
                    match api::get::<DraftInfo>(&format!("/drafts/{id}")).await {
                        Ok(d) => {
                            let mut init = ComposeInit::from_draft(&d);
                            init.windowed = windowed;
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
            if ctx.reading.get_untracked() == "pane" {
                let target = util::with_param(&pathname.get_untracked(), &search_str.get_untracked(), "open", Some(&format!("{}/{}", t.inbox_slug, t.thread_id)));
                navigate(&target, Default::default());
            } else {
                navigate(&format!("/i/{}/t/{}", t.inbox_slug, t.thread_id), Default::default());
            }
        }
    };
    // Keep the cursor on the conversation open in the pane.
    Effect::new(move |_| {
        let (Some(_), tid) = (open_param.get(), open_thread.get()) else { return };
        if let Some(i) = page.with(|p| p.as_ref().and_then(|p| p.threads.iter().position(|t| t.thread_id == tid))) {
            cursor.set(i);
        }
    });

    // Apply an action to the selection (or the cursor row), grouped per inbox.
    let act_on = move |action: ThreadAction, only_cursor: bool| {
        let list = threads();
        let sel = selected.get_untracked();
        let targets: Vec<ThreadSummary> = if !only_cursor && !sel.is_empty() {
            list.into_iter().filter(|t| sel.contains(&key(t))).collect()
        } else {
            list.get(cursor.get_untracked()).cloned().into_iter().collect()
        };
        // Shared drafts are not conversations: Trash discards them.
        let drafts: Vec<String> = targets.iter().filter_map(|t| t.thread_id.strip_prefix("draft:").map(str::to_string)).collect();
        if !drafts.is_empty() && matches!(action, ThreadAction::Trash | ThreadAction::DeleteForever) {
            discard_drafts(drafts);
        }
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

    let pane_open_now = move || ctx.reading.get_untracked() == "pane" && open_param.get_untracked().is_some();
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
                    if pane_open_now() {
                        if let Some(t) = threads().get(cursor.get_untracked()) {
                            open(t);
                        }
                    }
                }
                Some(Cmd::Prev) => {
                    cursor.update(|c| *c = c.saturating_sub(1));
                    util::scroll_into_view(&format!("row-{}", cursor.get_untracked()));
                    if pane_open_now() {
                        if let Some(t) = threads().get(cursor.get_untracked()) {
                            open(t);
                        }
                    }
                }
                // With a conversation open in the pane, it handles these itself.
                Some(Cmd::Archive | Cmd::MarkRead | Cmd::MarkUnread | Cmd::Trash | Cmd::Star | Cmd::Back) if pane_open_now() => {}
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
    // Deleting forever is for Managers of every selected conversation's mailbox.
    let can_delete_forever = move || {
        let t = threads();
        selected.with(|s| t.iter().filter(|x| s.contains(&key(x))).all(|x| role_in(&x.inbox_id) >= Role::Manager))
    };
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

    // Reading pane: the list's width, dragged by the splitter (280px to 70%).
    let list_w = RwSignal::new(None::<f64>);
    let dragging = RwSignal::new(false);
    Effect::new(move |_| {
        if let Some(w) = util::get_pref("list_w").and_then(|v| v.parse::<f64>().ok()) {
            list_w.set(Some(w));
        }
    });
    let drag_to = move |x: f64| {
        #[cfg(feature = "hydrate")]
        {
            let split = web_sys::window().and_then(|w| w.document()).and_then(|d| d.query_selector(".split.pane").ok().flatten());
            if let Some(el) = split {
                let r = el.get_bounding_client_rect();
                let w = (x - r.left()).clamp(280.0, (r.width() * 0.7).max(280.0));
                list_w.set(Some(w.round()));
            }
        }
        #[cfg(not(feature = "hydrate"))]
        let _ = x;
    };
    let mv = window_event_listener(leptos::ev::mousemove, move |ev| {
        if dragging.get_untracked() {
            ev.prevent_default();
            drag_to(ev.client_x() as f64);
        }
    });
    let up = window_event_listener(leptos::ev::mouseup, move |_| {
        if dragging.get_untracked() {
            dragging.set(false);
            if let Some(w) = list_w.get_untracked() {
                util::set_pref("list_w", &w.to_string());
            }
        }
    });
    on_cleanup(move || {
        mv.remove();
        up.remove();
    });
    let split_style = move || list_w.get().map(|w| format!("--list-w: {w}px")).unwrap_or_default();

    let open_row = open.clone();
    view! {
        <div class="split" class:pane=pane class:has-open=pane_open class:dragging=move || dragging.get() style=split_style>
        <section id="mailbox" aria-label=heading>
            <div class="mail-controls" class:has-selection=move || !selected.with(|s| s.is_empty())>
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
                                {move || can_delete_forever().then(|| view! {
                                    <button class="icon-text danger" on:click=move |_| ctx.ask("Delete forever?", "The selected conversations are deleted for everyone in this mailbox. This cannot be undone. Mail the retention rule still keeps stays until its time is up.", "Delete forever", move || act_on(ThreadAction::DeleteForever, false))>"Delete forever"</button>
                                })}
                            }.into_any(),
                            Some(Folder::Spam) => view! {
                                <button class="icon-text" on:click=move |_| act_on(ThreadAction::NotSpam, false)><i inner_html=icon("inbox")></i>"Not spam"</button>
                                {move || can_delete_forever().then(|| view! {
                                    <button class="icon-text danger" on:click=move |_| ctx.ask("Delete forever?", "The selected conversations are deleted for everyone in this mailbox. This cannot be undone. Mail the retention rule still keeps stays until its time is up.", "Delete forever", move || act_on(ThreadAction::DeleteForever, false))>"Delete forever"</button>
                                })}
                            }.into_any(),
                            Some(Folder::Drafts) => view! {
                                <button class="icon-text danger" on:click=move |_| {
                                    let n = selected.with_untracked(|s| s.len());
                                    ctx.ask(
                                        if n == 1 { "Discard draft?".to_string() } else { format!("Discard {n} drafts?") },
                                        "Drafts are shared: they are deleted for everyone in the mailbox.",
                                        "Discard",
                                        move || act_on(ThreadAction::Trash, false),
                                    )
                                }><i inner_html=icon("trash")></i>"Discard"</button>
                            }.into_any(),
                            Some(Folder::Inbox | Folder::Waiting) => view! {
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
                        } data-tip="Mark all as read" aria-label="Mark all as read"><i inner_html=icon("check")></i><span class="btn-text">"Mark all as read"</span></button>
                    </Show>
                </div>
                <div class="toolbar">
                    // The All view says so here (a single mailbox is named top left).
                    <Show when=move || view_key.with(|v| ctx.inbox(&v.inbox).is_none())>
                        <span class="list-scope all-scope" title="Conversations from every mailbox you can open"><span class="mbx-mark">"All"</span>"All inboxes"</span>
                    </Show>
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
            {move || {
                let place = match folder() {
                    Some(Folder::Trash) if !is_search() => "Trash",
                    Some(Folder::Spam) if !is_search() => "Spam",
                    _ => return None,
                };
                Some(view! {
                    <p class="trash-note"><i inner_html=icon("clock")></i>
                        <span>{format!("Conversations in {place} are deleted automatically after 30 days. Mail is also kept at least as long as the retention rule says (180 days after it was sent or received, unless set otherwise), so each row shows its own date. Only Managers can delete forever.")}</span>
                    </p>
                })
            }}
            <div id="message-list">
                {move || {
                    let list = threads();
                    if page.with(|p| p.is_none()) && error.with(|e| e.is_none()) {
                        return view! { <div class="loading-state"><span class="spinner"></span>"Loading mail…"</div> }.into_any();
                    }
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
                        let can_organize = role_in(&t.inbox_id) >= Role::User;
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
                        // Which mailbox the conversation is in: its own column in the All view.
                        let mailbox_col = show_inbox.then(|| {
                            let chip = ctx.inbox(&t.inbox_id).map(|i| view! { <MailboxChip inbox=i/> });
                            view! { <span class="mailbox-col">{chip}</span> }
                        });
                        let row_thread = t.thread_id.clone();
                        view! {
                            <article class="message" class:with-mailbox=show_inbox class:unread=t.unread class:cursor=move || cursor.get() == i
                                class:open=move || pane_open() && open_thread.get() == row_thread
                                class:checked=move || selected.with(|s| s.contains(&k))
                                id=format!("row-{i}") tabindex="0" aria-label=t.subject.clone()
                                on:click=move |_| { cursor.set(i); open_row(&t_open); }>
                                // The whole left strip selects (easier to hit on a phone).
                                <label class="row-check" on:click=|ev| ev.stop_propagation()>
                                    <input type="checkbox" aria-label="Select conversation" prop:checked=move || selected.with(|s| s.contains(&k2))
                                        on:change=move |ev| {
                                            let on = event_target_checked(&ev);
                                            let k = k3.clone();
                                            selected.update(|s| { if on { s.insert(k); } else { s.remove(&k); } });
                                        }/>
                                </label>
                                <button class="icon star" class:on=t.starred aria-label="Star" aria-pressed=t.starred.to_string() prop:disabled=!can_organize
                                    on:click=move |ev| {
                                        ev.stop_propagation();
                                        let a = if t_star.starred { ThreadAction::Unstar } else { ThreadAction::Star };
                                        ctx.act(t_star.inbox_id.clone(), vec![t_star.thread_id.clone()], a);
                                    }><i inner_html=icon("star")></i></button>
                                {mailbox_col}
                                <div class="sender">
                                    <crate::ui::SenderAvatar src=t.sender_avatar.clone() initials=t.sender_initials.clone() color=t.sender_color.clone()/>
                                    <span>{sender_line}</span>
                                </div>
                                <div class="summary">
                                    {move || replying().map(|r| view! { <span class="replying">{r}" · "</span> })}
                                    {(!labels.is_empty()).then(|| {
                                        let more = labels.len().saturating_sub(3);
                                        view! {
                                            <span class="row-tags">
                                                {labels.iter().take(3).map(|l| view! { <span class="tag" style=label_style(l.color)>{l.name.clone()}</span> }).collect_view()}
                                                {(more > 0).then(|| view! { <span class="tag more">{format!("+{more}")}</span> })}
                                            </span>
                                        }
                                    })}
                                    {t.badge.map(|b| view! { <span class=format!("mail-badge {}", badge_class(b)) title=b.explain()>{b.label()}</span> })}
                                    {t.deletes_at.map(|at| view! { <span class="mail-badge deletes" title=deletes_title(at, t.retained_until)>{deletes_label(at)}</span> })}
                                    <strong>{t.subject.clone()}</strong>
                                    <span class="snippet">{format!(" · {}", t.snippet)}</span>
                                </div>
                                <div class="tag-wrap">
                                    {t.has_attachment.then(|| view! { <i class="clip" inner_html=icon("clip")></i> })}
                                    {t.assignee.clone().map(|a| { let t = format!("Assigned to {}", a.name); view! { <crate::ui::Avatar person=a class="mini" title=t/> } })}
                                </div>
                                <time>{util::list_time(t.latest_at)}</time>
                            </article>
                        }
                    }).collect_view().into_any()
                }}
            </div>
        </section>
        <Show when=pane>
            <div class="splitter" role="separator" aria-orientation="vertical" aria-label="Resize the list" title="Drag to resize; double-click to reset"
                on:mousedown=move |ev| { ev.prevent_default(); dragging.set(true); }
                on:dblclick=move |_| { list_w.set(None); util::set_pref("list_w", ""); }></div>
            <div id="reading-pane" class="reading-pane">
                <Show when=move || open_param.get().is_some()
                    fallback=|| view! { <div class="empty pane-empty"><i inner_html=icon("mail")></i><p>"Select a conversation to read it here."</p></div> }>
                    {move || match open_draft.get() {
                        Some(id) => view! { <DraftPane draft_id=id close_href=Signal::derive(move || util::with_param(&pathname.get(), &search_str.get(), "open", None))/> }.into_any(),
                        None => view! { <ThreadView inbox_slug=open_slug thread_id=open_thread pane=true/> }.into_any(),
                    }}
                </Show>
            </div>
        </Show>
        </div>
    }
}

/// A draft opened from the list while the reading pane is on: edited right
/// there, beside the list. Closing, sending or discarding empties the pane.
#[component]
fn DraftPane(draft_id: String, close_href: Signal<String>) -> impl IntoView {
    let ctx = ctx();
    let navigate = use_navigate();
    let init = RwSignal::new(None::<ComposeInit>);
    {
        let id = draft_id.clone();
        spawn_local(async move {
            match api::get::<DraftInfo>(&format!("/drafts/{}", api::enc(&id))).await {
                Ok(d) => {
                    let mut i = ComposeInit::from_draft(&d);
                    if d.editor.id != ctx.me_id() {
                        i.read_only_editor = Some(d.editor.clone());
                    }
                    init.set(Some(i));
                }
                Err(e) => ctx.error(&e),
            }
        });
    }
    // Callbacks must be Send, so closing goes through a signal.
    let closed = RwSignal::new(0u32);
    Effect::new(move |_| {
        if closed.get() > 0 {
            ctx.bump_mail();
            navigate(&close_href.get_untracked(), Default::default());
        }
    });
    view! {
        <div class="draft-pane">
            {move || match init.get() {
                Some(i) => view! { <Composer init=i inline=true on_close=Callback::new(move |_| closed.update(|n| *n += 1))/> }.into_any(),
                None => view! { <div class="loading-state"><span class="spinner"></span>"Loading draft…"</div> }.into_any(),
            }}
        </div>
    }
}

/// Deletes shared drafts (by draft id), then refreshes the list.
fn discard_drafts(ids: Vec<String>) {
    let ctx = ctx();
    spawn_local(async move {
        let n = ids.len();
        let mut failed = None;
        for id in ids {
            if let Err(e) = api::delete::<ActionResult>(&format!("/drafts/{id}")).await {
                failed = Some(e);
            }
        }
        match failed {
            Some(e) => ctx.error(&e),
            None => ctx.toast(if n == 1 { "Draft discarded".to_string() } else { format!("{n} drafts discarded") }, None),
        }
        ctx.bump_mail();
        ctx.refresh_me();
    });
}

/// CSS class of a list badge.
pub fn badge_class(b: ThreadBadge) -> &'static str {
    match b {
        ThreadBadge::NeedsReply => "needs-reply",
        ThreadBadge::NoReplyNeeded => "no-reply",
        ThreadBadge::Automatic | ThreadBadge::Bounce | ThreadBadge::Report => "machine",
    }
}

/// Whole days from now until `at` (at least 0).
fn days_until(at: Millis) -> i64 {
    ((at - util::now_ms()).max(0) + 86_399_999) / 86_400_000
}

/// "Deleted in 12 days" (Trash and Spam rows).
pub fn deletes_label(at: Millis) -> String {
    match days_until(at) {
        0 => "Deleted today".into(),
        1 => "Deleted tomorrow".into(),
        d => format!("Deleted in {d} days"),
    }
}

pub fn deletes_title(at: Millis, retained_until: Option<Millis>) -> String {
    let when = util::full_time(at);
    match retained_until {
        Some(r) => format!(
            "Deleted automatically on {when}. The retention rule keeps it until {}: nobody can delete it forever before.",
            util::full_time(r)
        ),
        None => format!("Deleted automatically on {when}, 30 days after it was moved here. A Manager can delete it forever sooner."),
    }
}

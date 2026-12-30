//! The composer, used inline for replies and in the compose window.
//!
//! * Rich text (contenteditable + toolbar); the server sanitises the HTML.
//! * The user's default signature is copied into a NEW message once, so it can
//!   be edited by hand; someone taking over the draft gets no second copy.
//! * From: only this mailbox's own address and its aliases.
//! * Attachments upload straight into the mailbox's Stalwart account.
//! * Autosaves to the shared draft every 2 seconds, reports typing presence,
//!   sends with a 6-second undo, warns when a colleague replied meanwhile.
//! * Focus mode: full screen, for new mail and replies alike.

use crate::api;
use crate::state::{ctx, ComposeInit, Ctx, Undo};
use crate::util::{self, icon};
use leptos::prelude::*;
use leptos::task::spawn_local;
use poposta_api_types::*;
use poposta_core::signature;
use std::sync::{Arc, Mutex};

/// What a save still on its way must know after the composer is gone (its
/// signals are disposed by then).
#[derive(Default)]
struct Saving {
    /// A save is waiting for the server's answer.
    busy: bool,
    /// Set by Discard: that save must not bring the draft back.
    discarded: bool,
    /// Text typed after that save started, when the composer closed.
    last: Option<DraftInput>,
}

async fn put_draft(id: Option<String>, data: &DraftInput) -> api::ApiResult<DraftInfo> {
    match id {
        None => api::post("/drafts", data).await,
        Some(id) => api::put(&format!("/drafts/{id}"), data).await,
    }
}

/// Saves what was typed just before the composer closed.
async fn save_last(ctx: Ctx, id: Option<String>, data: DraftInput) {
    match put_draft(id, &data).await {
        Ok(_) => {
            ctx.bump_mail();
            ctx.refresh_me();
        }
        // Discarded or taken over meanwhile: nothing left to save into.
        Err(e) if e.status == 404 || e.status == 409 => {}
        Err(e) => ctx.toast(format!("Your last changes to the draft were not saved: {}", e.message), None),
    }
}

const MAX_FILE: f64 = 25.0 * 1024.0 * 1024.0;

#[component]
pub fn Composer(
    init: ComposeInit,
    #[prop(optional)] inline: bool,
    #[prop(optional)] start_full: bool,
    on_close: Callback<()>,
    /// Called once a send is accepted, with whether it also archives.
    #[prop(optional)] on_sent: Option<Callback<bool>>,
) -> impl IntoView {
    let ctx = ctx();
    let in_thread = init.thread_id.is_some();
    let inbox_id = init.inbox_id.clone();
    // Drafters write drafts; someone with the User role sends them.
    let can_send = ctx.inbox(&inbox_id).map(|i| i.role.can_send()).unwrap_or(false);
    let from = RwSignal::new(init.from.clone());
    let to = RwSignal::new(init.to.clone());
    let cc = RwSignal::new(init.cc.clone());
    let bcc = RwSignal::new(init.bcc.clone());
    let show_cc = RwSignal::new(!init.cc.is_empty() || !init.bcc.is_empty());
    let subject = RwSignal::new(init.subject.clone());
    // Replies hide the subject until "Edit subject" is pressed.
    let edit_subject = RwSignal::new(false);
    let body = RwSignal::new(init.body.clone());
    let draft_id = RwSignal::new(init.draft_id.clone());
    let read_only = RwSignal::new(init.read_only_editor.clone());
    let attachments = RwSignal::new(init.attachments.clone());
    let uploading = RwSignal::new(0usize);
    let status = RwSignal::new(String::new());
    let conflict = RwSignal::new(None::<SendConflict>);
    let sending = RwSignal::new(false);
    // Typed since the last save started.
    let dirty = RwSignal::new(false);
    let saving = Arc::new(Mutex::new(Saving::default()));
    let edit_gen = RwSignal::new(0u64);
    let full = RwSignal::new(start_full);
    let dragging = RwSignal::new(false);
    let editor = NodeRef::<leptos::html::Div>::new();
    let file_input = NodeRef::<leptos::html::Input>::new();
    let image_input = NodeRef::<leptos::html::Input>::new();
    // Where an image goes once uploaded: the caret when it was asked for.
    let saved_range = StoredValue::new_local(None::<SavedRange>);
    let thread_id = init.thread_id.clone();
    let in_reply_to = init.in_reply_to.clone();
    let seen_latest = init.seen_latest.clone();
    let is_new_draft = init.draft_id.is_none() && init.read_only_editor.is_none();
    let quote = init.quote.clone().unwrap_or_default();
    let initial_body = init.body.clone();
    let title = if init.draft_id.is_some() {
        "Draft"
    } else if init.subject.starts_with("Fwd:") {
        "Forward"
    } else if in_thread {
        "Reply"
    } else {
        "New message"
    };

    // Fill the editor once it exists. A new message gets the default signature
    // (and any quote) copied in; an existing draft shows exactly what was saved.
    let filled = StoredValue::new(false);
    let fill = move |html: String| {
        if filled.get_value() {
            return;
        }
        if let Some(el) = editor.get_untracked() {
            el.set_inner_html(&html);
            body.set(html);
            filled.set_value(true);
            // A new message starts where you type next: the recipient if there
            // is none yet (new message, forward), otherwise the text (reply).
            if is_new_draft {
                if to.get_untracked().trim().is_empty() {
                    util::focus("compose-to");
                } else {
                    focus_start(&el);
                }
            }
        }
    };
    {
        let inbox_id = inbox_id.clone();
        let quote = quote.clone();
        let initial_body = initial_body.clone();
        Effect::new(move |_| {
            if editor.get().is_none() {
                return;
            }
            if !is_new_draft {
                fill(initial_body.clone());
                return;
            }
            let inbox_id = inbox_id.clone();
            let quote = quote.clone();
            let initial_body = initial_body.clone();
            spawn_local(async move {
                let from_addr = from.get_untracked();
                let sig_html = match (
                    api::get::<SignatureSettings>(&format!("/inboxes/{}/signature", api::enc(&inbox_id))).await,
                    ctx.me.get_untracked(),
                    ctx.inbox(&inbox_id),
                ) {
                    (Ok(sig), Some(me), Some(inbox)) => {
                        let template = if sig.use_custom && !sig.custom.trim().is_empty() { sig.custom } else { sig.mailbox };
                        let text = signature::render(
                            &template,
                            &signature::SignatureContext {
                                name: &me.user.name,
                                email: &me.user.email,
                                inbox: &inbox.display_name,
                                address: &from_addr,
                            },
                        );
                        if text.trim().is_empty() {
                            String::new()
                        } else {
                            format!("<div class=\"signature\">-- <br>{}</div>", util::text_html(text.trim()))
                        }
                    }
                    _ => String::new(),
                };
                let start = if initial_body.is_empty() { "<div><br></div>".to_string() } else { initial_body };
                let gap = if sig_html.is_empty() { "" } else { "<div><br></div>" };
                let tail = if quote.is_empty() { String::new() } else { format!("<div><br></div>{quote}") };
                fill(format!("{start}{gap}{sig_html}{tail}"));
            });
        });
    }

    // Its row in the Drafts list was clicked while it is open here.
    if !inline {
        Effect::new(move |seen: Option<u64>| {
            let n = ctx.compose_full.get();
            if seen.is_some_and(|s| s != n) {
                full.set(true);
            }
            n
        });
    }

    // Someone else pressed "Take over" on this draft.
    Effect::new(move |_| {
        if let Some((id, by)) = ctx.taken_over.get() {
            if draft_id.get_untracked().as_deref() == Some(id.as_str()) && by.id != ctx.me_id() {
                read_only.set(Some(by.clone()));
                ctx.toast(format!("{} took over your draft. Your latest text is kept.", by.name), None);
            }
        }
    });

    let input = {
        let thread_id = thread_id.clone();
        let in_reply_to = in_reply_to.clone();
        let inbox_id = inbox_id.clone();
        move || DraftInput {
            inbox_id: inbox_id.clone(),
            thread_id: thread_id.clone(),
            in_reply_to: in_reply_to.clone(),
            from_address: from.get_untracked(),
            to: to.get_untracked(),
            cc: cc.get_untracked(),
            bcc: bcc.get_untracked(),
            subject: subject.get_untracked(),
            body: body.get_untracked(),
            attachments: attachments.get_untracked(),
        }
    };

    let save = {
        let input = input.clone();
        let saving = saving.clone();
        move || {
            if read_only.get_untracked().is_some() || sending.get_untracked() {
                return;
            }
            let data = input();
            let id = draft_id.get_untracked();
            status.set("Saving…".into());
            dirty.set(false);
            saving.lock().unwrap().busy = true;
            let saving = saving.clone();
            spawn_local(async move {
                let res = put_draft(id.clone(), &data).await;
                let (discarded, last) = {
                    let mut s = saving.lock().unwrap();
                    s.busy = false;
                    (s.discarded, s.last.take())
                };
                if discarded {
                    if let Ok(d) = res {
                        let _ = api::delete::<ActionResult>(&format!("/drafts/{}", d.id)).await;
                        ctx.bump_mail();
                    }
                    return;
                }
                // The composer closed while this was on its way.
                if draft_id.try_get_untracked().is_none() {
                    match (res, last) {
                        (Ok(d), Some(last)) => save_last(ctx, Some(d.id), last).await,
                        (Ok(_), None) => ctx.bump_mail(),
                        // Not saved: once more, with the newest text.
                        (Err(_), last) => save_last(ctx, id, last.unwrap_or(data)).await,
                    }
                    return;
                }
                match res {
                    Ok(d) => {
                        // The New message window remembers which draft it
                        // holds (without re-rendering), so opening that draft
                        // from the list again doesn't start a second editor.
                        if !inline {
                            let id = d.id.clone();
                            ctx.compose.update_untracked(|c| if let Some(c) = c { c.draft_id = Some(id) });
                        }
                        draft_id.set(Some(d.id));
                        status.set("Draft saved".into());
                    }
                    Err(e) if e.status == 409 => {
                        status.set(String::new());
                        ctx.toast(e.message, None);
                    }
                    Err(_) => {
                        dirty.set(true);
                        status.set("Not saved — will retry".into());
                    }
                }
            });
        }
    };

    // Closing (also by opening another draft or leaving the conversation)
    // must not lose what was typed since the last autosave.
    {
        let input = input.clone();
        let saving = saving.clone();
        on_cleanup(move || {
            // Sending: the message itself carries the text.
            if !dirty.get_untracked() || sending.get_untracked() || read_only.get_untracked().is_some() {
                return;
            }
            let data = input();
            let mut s = saving.lock().unwrap();
            if s.discarded {
                return;
            }
            // A first save on its way: wait for its draft instead of making a second one.
            if s.busy {
                s.last = Some(data);
            } else {
                spawn_local(save_last(ctx, draft_id.get_untracked(), data));
            }
        });
    }

    // Debounced autosave + typing presence.
    let changed = {
        let save = save.clone();
        let thread_id = thread_id.clone();
        let inbox_id = inbox_id.clone();
        move || {
            let g = edit_gen.get_untracked() + 1;
            edit_gen.set(g);
            dirty.set(true);
            status.set(String::new());
            if let Some(t) = thread_id.clone() {
                let inbox_id = inbox_id.clone();
                ctx.my_presence.set(Some((inbox_id.clone(), Some(t.clone()), Some(Activity::Typing))));
                // (try_: the composer may be closed by the time these run.)
                util::after(4000, move || {
                    if edit_gen.try_get_untracked() == Some(g) {
                        ctx.my_presence.set(Some((inbox_id, Some(t), Some(Activity::Replying))));
                    }
                });
            }
            let save = save.clone();
            util::after(2000, move || {
                if edit_gen.try_get_untracked() == Some(g) {
                    save();
                }
            });
        }
    };

    let sync_editor = {
        let changed = changed.clone();
        move || {
            if let Some(el) = editor.get_untracked() {
                body.set(el.inner_html());
            }
            changed();
        }
    };

    let send = {
        let input = input.clone();
        let seen_latest = seen_latest.clone();
        move |archive: bool, force: bool| {
            if read_only.get_untracked().is_some() || sending.get_untracked() {
                return;
            }
            if !can_send {
                ctx.toast("Your role here is Drafter: save the draft, and someone with the User role sends it", None);
                return;
            }
            if uploading.get_untracked() > 0 {
                ctx.toast("Wait for the attachments to finish uploading", None);
                return;
            }
            if let Some(el) = editor.get_untracked() {
                body.set(el.inner_html());
            }
            let req = SendRequest { draft: input(), draft_id: draft_id.get_untracked(), archive, seen_latest: seen_latest.clone(), force };
            sending.set(true);
            edit_gen.update(|g| *g += 1); // cancel pending autosave
            spawn_local(async move {
                match api::post::<_, SendAccepted>("/messages", &req).await {
                    Ok(acc) => {
                        ctx.toast(if archive { "Sending and archiving…" } else { "Sending…" }, Some(Undo::Send(acc.pending_id)));
                        ctx.bump_mail();
                        // Before closing: closing drops the reply box and its callbacks.
                        if let Some(cb) = on_sent {
                            cb.run(archive);
                        }
                        on_close.run(());
                    }
                    Err(e) => {
                        sending.set(false);
                        match e.body.clone().and_then(|b| serde_json::from_value::<SendConflict>(b).ok()) {
                            Some(c) if e.status == 409 => conflict.set(Some(c)),
                            _ => ctx.error(&e),
                        }
                    }
                }
            });
        }
    };

    // Drafter: save now and close; the draft stays shared in the mailbox.
    let save_and_close = {
        let input = input.clone();
        move || {
            if read_only.get_untracked().is_some() || sending.get_untracked() {
                return;
            }
            if uploading.get_untracked() > 0 {
                ctx.toast("Wait for the attachments to finish uploading", None);
                return;
            }
            if let Some(el) = editor.get_untracked() {
                body.set(el.inner_html());
            }
            edit_gen.update(|g| *g += 1); // cancel pending autosave
            let data = input();
            sending.set(true);
            spawn_local(async move {
                let res = put_draft(draft_id.get_untracked(), &data).await;
                sending.set(false);
                match res {
                    Ok(_) => {
                        dirty.set(false);
                        ctx.toast("Draft saved for the mailbox — someone with the User role can send it", None);
                        ctx.bump_mail();
                        on_close.run(());
                    }
                    Err(e) => ctx.error(&e),
                }
            });
        }
    };

    let discard = move || {
        saving.lock().unwrap().discarded = true;
        edit_gen.update(|g| *g += 1);
        if let Some(id) = draft_id.get_untracked() {
            if read_only.get_untracked().is_none() {
                spawn_local(async move {
                    match api::delete::<ActionResult>(&format!("/drafts/{id}")).await {
                        Ok(r) => ctx.toast(r.message, r.undo_token.map(|t| Undo::Drafts(vec![t]))),
                        Err(e) => ctx.error(&e),
                    }
                    ctx.bump_mail();
                    ctx.refresh_me();
                });
            }
        }
        on_close.run(());
    };

    // Attachments: upload each file, then autosave the draft.
    let add_files = {
        let inbox_id = inbox_id.clone();
        let changed = changed.clone();
        move |files: Vec<FileHandle>| {
            for f in files {
                if f.size > MAX_FILE {
                    ctx.toast(format!("{} is larger than 25 MB", f.name), None);
                    continue;
                }
                uploading.update(|n| *n += 1);
                let inbox_id = inbox_id.clone();
                let changed = changed.clone();
                spawn_local(async move {
                    match upload(&inbox_id, f).await {
                        Ok(a) => {
                            attachments.update(|l| l.push(a));
                            changed();
                        }
                        Err(e) => ctx.error(&e),
                    }
                    uploading.update(|n| *n = n.saturating_sub(1));
                });
            }
        }
    };

    // Images in the text: uploaded like attachments, shown from the mailbox's
    // attachment URL; sending turns them into inline (cid:) parts.
    let add_images = {
        let inbox_id = inbox_id.clone();
        let sync_editor = sync_editor.clone();
        move |files: Vec<FileHandle>| {
            for f in files {
                if !f.is_image() {
                    ctx.toast(format!("{} is not an image; attach it instead", f.name), None);
                    continue;
                }
                if f.size > MAX_FILE {
                    ctx.toast(format!("{} is larger than 25 MB", f.name), None);
                    continue;
                }
                uploading.update(|n| *n += 1);
                let inbox_id = inbox_id.clone();
                let sync_editor = sync_editor.clone();
                spawn_local(async move {
                    match upload(&inbox_id, f).await {
                        Ok(a) => {
                            let src = format!(
                                "/api/v1/attachments/{}/{}/{}?type={}",
                                api::enc(&inbox_id), api::enc(&a.blob_id), api::enc(&a.name), api::enc(&a.mime_type)
                            );
                            let html = format!(
                                "<img src=\"{src}\" alt=\"{}\" style=\"max-width:100%;height:auto\">",
                                poposta_core::display::escape_html(&a.name)
                            );
                            if let Some(el) = editor.get_untracked() {
                                insert_html_at(&el, saved_range.get_value(), &html);
                            }
                            sync_editor();
                        }
                        Err(e) => ctx.error(&e),
                    }
                    uploading.update(|n| *n = n.saturating_sub(1));
                });
            }
        }
    };

    // From: this mailbox's address and its aliases only.
    let from_options = {
        let inbox_id = inbox_id.clone();
        move || {
            ctx.inbox(&inbox_id)
                .map(|i| {
                    let mut v = vec![(i.display_name.clone(), i.address.clone())];
                    v.extend(i.aliases.iter().map(|a| (a.display_name.clone().unwrap_or_else(|| i.display_name.clone()), a.address.clone())));
                    v
                })
                .unwrap_or_default()
        }
    };

    let keydown = {
        let send = send.clone();
        move |ev: leptos::ev::KeyboardEvent| {
            if (ev.meta_key() || ev.ctrl_key()) && ev.key() == "Enter" {
                ev.prevent_default();
                send(ev.shift_key(), false);
            } else if ev.key() == "Escape" && full.get_untracked() {
                ev.prevent_default();
                ev.stop_propagation();
                full.set(false);
            }
        }
    };

    let sync_cb = Callback::new({ let sync = sync_editor.clone(); move |_| sync() });
    let inbox_id_tpl = inbox_id.clone();
    let c_to = changed.clone();
    let inbox_id_cc = inbox_id.clone();
    let inbox_id_bcc = inbox_id.clone();
    let c_cc = changed.clone();
    let c_bcc = changed.clone();
    let c_subj = changed.clone();
    let c_from = changed.clone();
    let c_rm = changed.clone();
    let sync_input = sync_editor.clone();
    let send_btn = send.clone();
    let send_archive_btn = send.clone();
    let send_force = send.clone();
    let add_from_picker = add_files.clone();
    let add_images_picker = add_images.clone();
    let add_images_paste = add_images.clone();
    let add_from_drop = add_files.clone();

    view! {
        <Show when=move || full.get()>
            <div class="compose-backdrop" on:click=move |_| full.set(false)></div>
        </Show>
        <div class="reply-form" class:inline=inline class:fullscreen=move || full.get() class:dragging=move || dragging.get()
            on:keydown=keydown
            on:dragover=move |ev: leptos::ev::DragEvent| { ev.prevent_default(); if read_only.get_untracked().is_none() { dragging.set(true); } }
            on:dragleave=move |_| dragging.set(false)
            on:drop=move |ev: leptos::ev::DragEvent| {
                ev.prevent_default();
                dragging.set(false);
                if read_only.get_untracked().is_none() {
                    add_from_drop(dropped_files(&ev));
                }
            }>
            <div class="compose-head">
                <b>{title}</b>
                <span class="save-status">{move || if uploading.get() > 0 { format!("Uploading {}…", uploading.get()) } else { status.get() }}</span>
                <Show when=move || in_thread && !edit_subject.get() && read_only.get().is_none()>
                    <button type="button" class="icon-text edit-subject" data-tip="Change the subject of this reply"
                        on:click=move |_| { edit_subject.set(true); util::after(30, || util::focus("compose-subject")); }>
                        <i inner_html=icon("pen")></i>"Edit subject"
                    </button>
                </Show>
                <button type="button" class="icon compose-expand" title=move || if full.get() { "Exit full screen (Esc)" } else { "Full screen" }
                    on:click=move |_| full.update(|f| *f = !*f)>
                    <i inner_html=move || icon(if full.get() { "shrink" } else { "expand" })></i>
                </button>
                // Inline replies close via Discard on wide screens; on phones they
                // are full screen and need this button too (CSS decides).
                <button type="button" class="icon compose-close" title="Close (the draft is kept)" aria-label="Close" on:click=move |_| on_close.run(())>
                    <i inner_html=icon("close")></i>
                </button>
            </div>
            {move || read_only.get().map(|p| view! {
                <div class="notice warn">{format!("{} is editing this draft. You can read it, or take it over from the conversation.", p.name)}</div>
            })}
            {move || conflict.get().map(|c| {
                let send_force = send_force.clone();
                view! {
                    <div class="notice warn conflict">
                        <span>{c.message.clone()}</span>
                        <button class="icon-text" on:click=move |_| { conflict.set(None); on_close.run(()); }>"Review"</button>
                        <button class="primary" on:click=move |_| { conflict.set(None); send_force(false, true); }>"Send anyway"</button>
                    </div>
                }
            })}
            <label>"From"
                {
                    let from_count = from_options.clone();
                    let from_options2 = from_options.clone();
                    let from_options = from_options.clone();
                    let c_from = c_from.clone();
                    view! {
                        <Show when=move || { from_count().len() > 1 }
                            fallback=move || {
                                let (name, addr) = from_options2.clone()().into_iter().next().unwrap_or_default();
                                view! { <span class="from-fixed">{format!("{name} <{addr}>")}</span> }
                            }>
                            <select prop:disabled=move || read_only.get().is_some() on:change={ let c = c_from.clone(); move |ev| { from.set(event_target_value(&ev)); c(); } }>
                                {
                                    let opts = from_options.clone();
                                    move || opts().into_iter().map(|(name, addr)| {
                                        let selected = addr.eq_ignore_ascii_case(&from.get_untracked());
                                        view! { <option value=addr.clone() selected=selected>{format!("{name} <{addr}>")}</option> }
                                    }).collect_view()
                                }
                            </select>
                        </Show>
                    }
                }
            </label>
            <label>"To"
                <RecipientInput value=to inbox_id=inbox_id.clone() read_only input_id="compose-to" on_change=Callback::new(move |_| c_to())/>
                <Show when=move || !show_cc.get()>
                    <button type="button" class="link" tabindex="-1" on:click=move |_| show_cc.set(true)>"Cc/Bcc"</button>
                </Show>
            </label>
            <Show when=move || show_cc.get()>
                <label>"Cc"<RecipientInput value=cc inbox_id=inbox_id_cc.clone() read_only on_change=Callback::new({ let c = c_cc.clone(); move |_| c() })/></label>
                <label>"Bcc"<RecipientInput value=bcc inbox_id=inbox_id_bcc.clone() read_only on_change=Callback::new({ let c = c_bcc.clone(); move |_| c() })/></label>
            </Show>
            <Show when=move || !in_thread || edit_subject.get()>
                <label>"Subject"<input id="compose-subject" type="text" prop:value=move || subject.get() prop:readonly=move || read_only.get().is_some() on:input={ let c = c_subj.clone(); move |ev| { subject.set(event_target_value(&ev)); c(); } }/></label>
            </Show>
            <Show when=move || read_only.get().is_none()>
                <div class="toolbar-rte" role="toolbar" aria-label="Formatting">
                    <FormatButtons editor_id="compose-body" on_change=sync_cb/>
                    <span class="toolbar-separator"></span>
                    <button type="button" class="tool" tabindex="-1" data-tip="Insert image" aria-label="Insert image"
                        on:mousedown=move |ev| { ev.prevent_default(); if let Some(el) = editor.get_untracked() { saved_range.set_value(save_range(&el)); } }
                        on:click=move |_| if let Some(i) = image_input.get_untracked() { i.click(); }>
                        <i inner_html=icon("image")></i>
                    </button>
                    <input type="file" accept="image/*" multiple=true hidden=true node_ref=image_input
                        on:change={ let add = add_images_picker.clone(); move |ev| { add(picked_files(&ev)); clear_input(&ev); } }/>
                    <button type="button" class="tool" tabindex="-1" data-tip="Attach files" aria-label="Attach files"
                        on:click=move |_| if let Some(i) = file_input.get_untracked() { i.click(); }>
                        <i inner_html=icon("clip")></i>
                    </button>
                    <input type="file" multiple=true hidden=true node_ref=file_input
                        on:change={ let add = add_from_picker.clone(); move |ev| { add(picked_files(&ev)); clear_input(&ev); } }/>
                </div>
            </Show>
            <div class="rte" id="compose-body" node_ref=editor role="textbox" aria-multiline="true" aria-label="Message"
                contenteditable=move || if read_only.get().is_some() { "false" } else { "true" }
                on:input=move |_| sync_input()
                on:paste=move |ev: leptos::ev::ClipboardEvent| {
                    // A pasted image (screenshot, copied picture) goes into the text.
                    let files = pasted_images(&ev);
                    if !files.is_empty() {
                        ev.prevent_default();
                        if let Some(el) = editor.get_untracked() { saved_range.set_value(save_range(&el)); }
                        add_images_paste(files);
                    }
                }></div>
            {move || {
                let list = attachments.get();
                (!list.is_empty()).then(|| view! {
                    <div class="attach-list">
                        {list.into_iter().map(|a| {
                            let blob = a.blob_id.clone();
                            let c_rm = c_rm.clone();
                            view! {
                                <span class="attach-chip" title=a.mime_type.clone()>
                                    <i inner_html=icon("file")></i>
                                    <span>{a.name.clone()}</span>
                                    <small>{util::human_size(a.size)}</small>
                                    <Show when=move || read_only.get().is_none()>
                                        <button type="button" class="tag-x" aria-label="Remove attachment" on:click={
                                            let blob = blob.clone();
                                            let c_rm = c_rm.clone();
                                            move |_| { attachments.update(|l| l.retain(|x| x.blob_id != blob)); c_rm(); }
                                        }>"×"</button>
                                    </Show>
                                </span>
                            }
                        }).collect_view()}
                    </div>
                })
            }}
            <div class="dialog-actions">
                {if can_send {
                    view! {
                        <button class="primary" title="Send (Ctrl/Cmd+Enter)" prop:disabled=move || read_only.get().is_some() || sending.get()
                            on:click=move |_| send_btn(false, false)><i inner_html=icon("send")></i>"Send"</button>
                    }.into_any()
                } else {
                    let save_and_close = save_and_close.clone();
                    view! {
                        <button class="primary" title="Your role is Drafter: the draft is shared with the mailbox, and someone with the User role sends it"
                            prop:disabled=move || read_only.get().is_some() || sending.get()
                            on:click=move |_| save_and_close()><i inner_html=icon("draft")></i>"Save draft"</button>
                        <small class="muted drafter-note">"Drafter: you can't send from this mailbox"</small>
                    }.into_any()
                }}
                <Show when=move || in_thread && can_send>
                    <button class="icon-text" title="Send and archive (Ctrl/Cmd+Shift+Enter)" prop:disabled=move || read_only.get().is_some() || sending.get()
                        on:click={ let s = send_archive_btn.clone(); move |_| s(true, false) }>"Send & archive"</button>
                </Show>
                <Show when=move || read_only.get().is_none()>
                    <crate::templates::TemplatesMenu inbox_id=inbox_id_tpl.clone() editor saved_range subject in_thread on_change=sync_cb/>
                </Show>
                <span class="drop-hint">"Drop files here to attach"</span>
                <button class="icon-text push-right discard" class:danger=move || read_only.get().is_none()
                    title=move || if read_only.get().is_some() { "Close" } else { "Delete this draft" }
                    on:click=move |_| if read_only.get_untracked().is_some() { on_close.run(()) } else { discard() }>
                    {move || if read_only.get().is_some() {
                        view! { "Close" }.into_any()
                    } else {
                        view! { <i inner_html=icon("trash")></i>"Discard draft" }.into_any()
                    }}
                </button>
            </div>
        </div>
    }
}

/// The formatting buttons of a rich-text editor (the composer, the template
/// editor), for inside a `.toolbar-rte`. They act on the selection in the
/// element `editor_id`.
#[component]
pub fn FormatButtons(editor_id: &'static str, on_change: Callback<()>) -> impl IntoView {
    let palette = RwSignal::new(false);
    let sync_editor = move || on_change.run(());
    let tool = move |cmd: &'static str, glyph: &'static str, label: &'static str| {
        view! {
            <button type="button" class="tool" tabindex="-1" data-tip=label aria-label=label
                on:mousedown=|ev| ev.prevent_default()
                on:click=move |_| {
                    if cmd == "createLink" {
                        if let Some(url) = prompt("Link address (https://…)") {
                            let url = url.trim().to_string();
                            if !url.is_empty() {
                                let url = if url.contains("://") || url.starts_with("mailto:") { url } else { format!("https://{url}") };
                                exec(cmd, Some(&url));
                            }
                        }
                    } else if cmd == "blockquote" {
                        exec("formatBlock", Some("blockquote"));
                    } else {
                        exec(cmd, None);
                    }
                    sync_editor();
                }>
                <i inner_html=icon(glyph)></i>
            </button>
        }
    };

    view! {
        <select class="tool-select" tabindex="-1" data-tip="Text style" aria-label="Text style"
            on:mousedown=move |_| save_selection()
            on:change={ let sync = sync_editor; move |ev| {
                let v = event_target_value(&ev);
                restore_selection(editor_id);
                exec("formatBlock", Some(&format!("<{v}>")));
                sync();
                reset_select(&ev);
            } }>
            <option value="" selected=true disabled=true>"Style"</option>
            <option value="div">"Normal text"</option>
            <option value="h1">"Title"</option>
            <option value="h2">"Heading"</option>
            <option value="h3">"Subheading"</option>
            <option value="pre">"Code"</option>
        </select>
        <select class="tool-select" tabindex="-1" data-tip="Text size" aria-label="Text size"
            on:mousedown=move |_| save_selection()
            on:change={ let sync = sync_editor; move |ev| {
                let v = event_target_value(&ev);
                restore_selection(editor_id);
                exec("fontSize", Some(&v));
                sync();
                reset_select(&ev);
            } }>
            <option value="" selected=true disabled=true>"Size"</option>
            <option value="2">"Small"</option>
            <option value="3">"Normal"</option>
            <option value="5">"Large"</option>
            <option value="6">"Huge"</option>
        </select>
        <span class="toolbar-separator"></span>
        {tool("bold", "bold", "Bold (Ctrl/Cmd+B)")}
        {tool("italic", "italic", "Italic (Ctrl/Cmd+I)")}
        {tool("underline", "underline", "Underline (Ctrl/Cmd+U)")}
        {tool("strikeThrough", "strike", "Strikethrough")}
        <span class="color-tool">
            <button type="button" class="tool" tabindex="-1" data-tip="Text and background colour" aria-label="Colour"
                on:mousedown=|ev| ev.prevent_default()
                on:click=move |_| palette.update(|p| *p = !*p)>
                <i inner_html=icon("palette")></i>
            </button>
            <Show when=move || palette.get()>
                <div class="palette" on:mousedown=|ev| ev.prevent_default()>
                    <div class="palette-col">
                        <small>"Text colour"</small>
                        <div class="swatch-grid">
                            {COLORS.iter().map(|c| {
                                let sync = sync_editor;
                                view! { <button type="button" class="swatch-dot" tabindex="-1" style=format!("background:{c}") data-tip=*c
                                    on:click=move |_| { exec("foreColor", Some(*c)); sync(); palette.set(false); }></button> }
                            }).collect_view()}
                        </div>
                    </div>
                    <div class="palette-col">
                        <small>"Background"</small>
                        <div class="swatch-grid">
                            {BACKGROUNDS.iter().map(|c| {
                                let sync = sync_editor;
                                view! { <button type="button" class="swatch-dot" tabindex="-1" style=format!("background:{c}") data-tip=*c
                                    on:click=move |_| { exec("backColor", Some(*c)); sync(); palette.set(false); }></button> }
                            }).collect_view()}
                        </div>
                    </div>
                </div>
            </Show>
        </span>
        <span class="toolbar-separator"></span>
        {tool("justifyLeft", "align-left", "Align left")}
        {tool("justifyCenter", "align-center", "Align centre")}
        {tool("justifyRight", "align-right", "Align right")}
        <span class="toolbar-separator"></span>
        {tool("insertUnorderedList", "ul", "Bulleted list")}
        {tool("insertOrderedList", "ol", "Numbered list")}
        {tool("outdent", "outdent", "Decrease indent")}
        {tool("indent", "indent", "Increase indent")}
        {tool("blockquote", "quote", "Quote")}
        {tool("createLink", "link", "Insert link")}
        {tool("removeFormat", "clear", "Remove formatting")}
    }
}

// ---------------------------------------------------------------------------
// Browser helpers (no-ops during server rendering)
// ---------------------------------------------------------------------------

/// A picked or dropped file.
pub struct FileHandle {
    pub name: String,
    pub size: f64,
    #[cfg(feature = "hydrate")]
    file: web_sys::File,
}

impl FileHandle {
    fn is_image(&self) -> bool {
        #[cfg(feature = "hydrate")]
        {
            self.file.type_().starts_with("image/")
        }
        #[cfg(not(feature = "hydrate"))]
        {
            false
        }
    }
}

#[cfg(feature = "hydrate")]
pub(crate) type SavedRange = web_sys::Range;
#[cfg(not(feature = "hydrate"))]
pub(crate) type SavedRange = ();

/// The selection, if it is inside `editor`.
pub(crate) fn save_range(editor: &leptos::web_sys::HtmlDivElement) -> Option<SavedRange> {
    #[cfg(feature = "hydrate")]
    {
        let sel = web_sys::window()?.get_selection().ok()??;
        if sel.range_count() == 0 {
            return None;
        }
        let r = sel.get_range_at(0).ok()?;
        let node = r.common_ancestor_container().ok()?;
        editor.contains(Some(&node)).then_some(r)
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = editor;
        None
    }
}

/// Inserts HTML at a saved caret position in the editor (or at its end).
pub(crate) fn insert_html_at(editor: &leptos::web_sys::HtmlDivElement, range: Option<SavedRange>, html: &str) {
    #[cfg(feature = "hydrate")]
    {
        let _ = editor.focus();
        if let (Some(w), Some(doc)) = (web_sys::window(), web_sys::window().and_then(|w| w.document())) {
            if let Ok(Some(sel)) = w.get_selection() {
                let r = range.or_else(|| {
                    let r = doc.create_range().ok()?;
                    r.select_node_contents(editor).ok()?;
                    r.collapse_with_to_start(false);
                    Some(r)
                });
                if let Some(r) = r {
                    let _ = sel.remove_all_ranges();
                    let _ = sel.add_range(&r);
                }
            }
        }
        exec("insertHTML", Some(html));
    }
    #[cfg(not(feature = "hydrate"))]
    let _ = (editor, range, html);
}

fn pasted_images(ev: &leptos::ev::ClipboardEvent) -> Vec<FileHandle> {
    #[cfg(feature = "hydrate")]
    {
        from_list(ev.clipboard_data().and_then(|d| d.files())).into_iter().filter(|f| f.is_image()).collect()
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = ev;
        vec![]
    }
}

const COLORS: [&str; 16] = [
    "#000000", "#434343", "#666666", "#999999", "#cc0000", "#e69138", "#f1c232", "#6aa84f",
    "#45818e", "#3c78d8", "#3d85c6", "#674ea7", "#a64d79", "#85200c", "#0b5394", "#ffffff",
];
const BACKGROUNDS: [&str; 16] = [
    "#ffffff", "#f3f3f3", "#d9d9d9", "#fff2cc", "#fce5cd", "#f4cccc", "#d9ead3", "#d0e0e3",
    "#cfe2f3", "#d9d2e9", "#ead1dc", "#ffe599", "#b6d7a8", "#9fc5e8", "#b4a7d6", "#ea9999",
];

#[cfg(feature = "hydrate")]
thread_local! {
    static SAVED_RANGE: std::cell::RefCell<Option<web_sys::Range>> = const { std::cell::RefCell::new(None) };
}

/// Focuses the editor with the caret at the very start of the text (before
/// the signature and any quote), so typing starts the message.
pub(crate) fn focus_start(editor: &leptos::web_sys::HtmlDivElement) {
    #[cfg(feature = "hydrate")]
    {
        let _ = editor.focus();
        if let (Some(w), Some(doc)) = (web_sys::window(), web_sys::window().and_then(|w| w.document())) {
            if let (Ok(Some(sel)), Ok(r)) = (w.get_selection(), doc.create_range()) {
                let first: web_sys::Node = match editor.first_element_child() {
                    Some(c) => c.into(),
                    None => editor.clone().into(),
                };
                if r.select_node_contents(&first).is_ok() {
                    r.collapse_with_to_start(true);
                    let _ = sel.remove_all_ranges();
                    let _ = sel.add_range(&r);
                }
            }
        }
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = editor;
    }
}

/// Selects (dropdowns) take focus from the editor; keep its selection.
fn save_selection() {
    #[cfg(feature = "hydrate")]
    {
        let range = web_sys::window().and_then(|w| w.get_selection().ok().flatten()).and_then(|s| s.get_range_at(0).ok());
        SAVED_RANGE.with(|r| *r.borrow_mut() = range);
    }
}

fn restore_selection(editor_id: &str) {
    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::JsCast;
        if let Some(el) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.get_element_by_id(editor_id))
            .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
        {
            let _ = el.focus();
        }
        SAVED_RANGE.with(|r| {
            if let (Some(range), Some(sel)) = (r.borrow().as_ref(), web_sys::window().and_then(|w| w.get_selection().ok().flatten())) {
                let _ = sel.remove_all_ranges();
                let _ = sel.add_range(range);
            }
        });
    }
    #[cfg(not(feature = "hydrate"))]
    let _ = editor_id;
}

fn reset_select(ev: &leptos::ev::Event) {
    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::JsCast;
        if let Some(sel) = ev.target().and_then(|t| t.dyn_into::<web_sys::HtmlSelectElement>().ok()) {
            sel.set_selected_index(0);
        }
    }
    #[cfg(not(feature = "hydrate"))]
    let _ = ev;
}

fn exec(cmd: &str, value: Option<&str>) {
    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::JsCast;
        if let Some(doc) = web_sys::window().and_then(|w| w.document()).and_then(|d| d.dyn_into::<web_sys::HtmlDocument>().ok()) {
            let _ = doc.exec_command_with_show_ui_and_value(cmd, false, value.unwrap_or(""));
        }
    }
    #[cfg(not(feature = "hydrate"))]
    let _ = (cmd, value);
}

fn prompt(msg: &str) -> Option<String> {
    #[cfg(feature = "hydrate")]
    {
        web_sys::window().and_then(|w| w.prompt_with_message(msg).ok()).flatten()
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = msg;
        None
    }
}

#[cfg(feature = "hydrate")]
fn from_list(list: Option<web_sys::FileList>) -> Vec<FileHandle> {
    let mut out = Vec::new();
    if let Some(list) = list {
        for i in 0..list.length() {
            if let Some(f) = list.get(i) {
                out.push(FileHandle { name: f.name(), size: f.size(), file: f });
            }
        }
    }
    out
}

fn picked_files(ev: &leptos::ev::Event) -> Vec<FileHandle> {
    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::JsCast;
        let input = ev.target().and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok());
        from_list(input.and_then(|i| i.files()))
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = ev;
        vec![]
    }
}

fn clear_input(ev: &leptos::ev::Event) {
    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::JsCast;
        if let Some(i) = ev.target().and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok()) {
            i.set_value("");
        }
    }
    #[cfg(not(feature = "hydrate"))]
    let _ = ev;
}

fn dropped_files(ev: &leptos::ev::DragEvent) -> Vec<FileHandle> {
    #[cfg(feature = "hydrate")]
    {
        from_list(ev.data_transfer().and_then(|d| d.files()))
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = ev;
        vec![]
    }
}

async fn upload(inbox_id: &str, f: FileHandle) -> api::ApiResult<OutgoingAttachment> {
    #[cfg(feature = "hydrate")]
    {
        api::upload_file(&format!("/inboxes/{}/upload", api::enc(inbox_id)), f.file).await
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = (inbox_id, f);
        std::future::pending().await
    }
}

// ---------------------------------------------------------------------------
// Recipient fields with address book suggestions
// ---------------------------------------------------------------------------

/// A To/Cc/Bcc field: comma-separated addresses, with suggestions from the
/// address book for the part being typed (↑/↓ to choose, Enter or Tab to take).
#[component]
fn RecipientInput(
    value: RwSignal<String>,
    #[prop(into)] inbox_id: String,
    read_only: RwSignal<Option<Person>>,
    on_change: Callback<()>,
    #[prop(optional)] input_id: Option<&'static str>,
) -> impl IntoView {
    let suggestions = RwSignal::new(Vec::<Contact>::new());
    let active = RwSignal::new(0usize);
    let seq = RwSignal::new(0u64);
    let inbox_id = StoredValue::new(inbox_id);
    let close = move || {
        seq.update(|g| *g += 1);
        suggestions.set(vec![]);
    };
    let lookup = move || {
        let v = value.get_untracked();
        let token = v.rsplit([',', ';']).next().unwrap_or("").trim().to_string();
        let g = seq.get_untracked() + 1;
        seq.set(g);
        if token.is_empty() || token.contains('>') {
            suggestions.set(vec![]);
            return;
        }
        util::after(120, move || {
            if seq.get_untracked() != g {
                return;
            }
            spawn_local(async move {
                let url = format!("/contacts?suggest=true&limit=8&inbox={}&q={}", api::enc(&inbox_id.get_value()), api::enc(&token));
                if let Ok(list) = api::get::<Vec<Contact>>(&url).await {
                    if seq.get_untracked() != g {
                        return;
                    }
                    // Leave out people already in the field.
                    let v = value.get_untracked().to_lowercase();
                    let mut parts: Vec<&str> = v.split([',', ';']).collect();
                    parts.pop();
                    let list: Vec<Contact> = list.into_iter().filter(|c| !parts.iter().any(|p| p.contains(&c.email))).collect();
                    active.set(0);
                    suggestions.set(list);
                }
            });
        });
    };
    let pick = move |c: Contact| {
        let v = value.get_untracked();
        let head = match v.rfind([',', ';']) {
            Some(i) => format!("{}, ", v[..i].trim_end()),
            None => String::new(),
        };
        value.set(format!("{head}{}, ", c.recipient()));
        close();
        on_change.run(());
    };
    view! {
        <span class="recipient-field">
            <input id=input_id type="text" autocomplete="off" spellcheck="false" role="combobox"
                aria-autocomplete="list" aria-expanded=move || (!suggestions.with(|s| s.is_empty())).to_string()
                prop:value=move || value.get() prop:readonly=move || read_only.get().is_some()
                on:input=move |ev| { value.set(event_target_value(&ev)); on_change.run(()); lookup(); }
                on:blur=move |_| close()
                on:keydown=move |ev| {
                    let n = suggestions.with_untracked(|s| s.len());
                    if n == 0 {
                        return;
                    }
                    match ev.key().as_str() {
                        "ArrowDown" => { ev.prevent_default(); active.update(|a| *a = (*a + 1) % n); }
                        "ArrowUp" => { ev.prevent_default(); active.update(|a| *a = (*a + n - 1) % n); }
                        "Enter" | "Tab" if !ev.ctrl_key() && !ev.meta_key() && !ev.shift_key() => {
                            ev.prevent_default();
                            ev.stop_propagation();
                            if let Some(c) = suggestions.with_untracked(|s| s.get(active.get_untracked()).cloned()) {
                                pick(c);
                            }
                        }
                        "Escape" => { ev.prevent_default(); ev.stop_propagation(); close(); }
                        _ => {}
                    }
                }/>
            <Show when=move || !suggestions.with(|s| s.is_empty())>
                <ul class="suggest" role="listbox">
                    {move || suggestions.get().into_iter().enumerate().map(|(i, c)| {
                        let color = poposta_core::display::avatar_color(&c.email);
                        let initials = poposta_core::display::initials(if c.name.is_empty() { &c.email } else { &c.name });
                        let label = if c.name.is_empty() { c.email.clone() } else { c.name.clone() };
                        let email = c.email.clone();
                        let has_name = !c.name.is_empty();
                        view! {
                            <li role="option" class:active=move || active.get() == i aria-selected=move || (active.get() == i).to_string()
                                on:mouseenter=move |_| active.set(i)
                                on:mousedown=move |ev| { ev.prevent_default(); pick(c.clone()); }>
                                <span class=format!("avatar mini av-{color}")>{initials}</span>
                                <span class="suggest-copy"><b>{label}</b>{has_name.then(|| view! { <small>{email}</small> })}</span>
                            </li>
                        }
                    }).collect_view()}
                </ul>
            </Show>
        </span>
    }
}

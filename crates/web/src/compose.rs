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
use crate::state::{ctx, ComposeInit, Undo};
use crate::util::{self, icon};
use leptos::prelude::*;
use leptos::task::spawn_local;
use poposta_api_types::*;
use poposta_core::signature;

const MAX_FILE: f64 = 25.0 * 1024.0 * 1024.0;

#[component]
pub fn Composer(
    init: ComposeInit,
    #[prop(optional)] inline: bool,
    #[prop(optional)] start_full: bool,
    on_close: Callback<()>,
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
    let edit_gen = RwSignal::new(0u64);
    let full = RwSignal::new(start_full);
    let dragging = RwSignal::new(false);
    let palette = RwSignal::new(false);
    let editor = NodeRef::<leptos::html::Div>::new();
    let file_input = NodeRef::<leptos::html::Input>::new();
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
        move || {
            if read_only.get_untracked().is_some() || sending.get_untracked() {
                return;
            }
            let data = input();
            status.set("Saving…".into());
            spawn_local(async move {
                let res = match draft_id.get_untracked() {
                    None => api::post::<_, DraftInfo>("/drafts", &data).await,
                    Some(id) => api::put::<_, DraftInfo>(&format!("/drafts/{id}"), &data).await,
                };
                match res {
                    Ok(d) => {
                        draft_id.set(Some(d.id));
                        status.set("Draft saved".into());
                    }
                    Err(e) if e.status == 409 => {
                        status.set(String::new());
                        ctx.toast(e.message, None);
                    }
                    Err(_) => status.set("Not saved — will retry".into()),
                }
            });
        }
    };

    // Debounced autosave + typing presence.
    let changed = {
        let save = save.clone();
        let thread_id = thread_id.clone();
        let inbox_id = inbox_id.clone();
        move || {
            let g = edit_gen.get_untracked() + 1;
            edit_gen.set(g);
            status.set(String::new());
            if let Some(t) = thread_id.clone() {
                let inbox_id = inbox_id.clone();
                ctx.my_presence.set(Some((inbox_id.clone(), Some(t.clone()), Some(Activity::Typing))));
                util::after(4000, move || {
                    if edit_gen.get_untracked() == g {
                        ctx.my_presence.set(Some((inbox_id, Some(t), Some(Activity::Replying))));
                    }
                });
            }
            let save = save.clone();
            util::after(2000, move || {
                if edit_gen.get_untracked() == g {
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
                let res = match draft_id.get_untracked() {
                    None => api::post::<_, DraftInfo>("/drafts", &data).await,
                    Some(id) => api::put::<_, DraftInfo>(&format!("/drafts/{id}"), &data).await,
                };
                sending.set(false);
                match res {
                    Ok(_) => {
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
        edit_gen.update(|g| *g += 1);
        if let Some(id) = draft_id.get_untracked() {
            if read_only.get_untracked().is_none() {
                spawn_local(async move {
                    let _ = api::delete::<ActionResult>(&format!("/drafts/{id}")).await;
                    ctx.bump_mail();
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

    let tool = {
        let sync_editor = sync_editor.clone();
        move |cmd: &'static str, glyph: &'static str, label: &'static str| {
            let sync_editor = sync_editor.clone();
            view! {
                <button type="button" class="tool" data-tip=label aria-label=label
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
        }
    };

    let c_to = changed.clone();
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
                <input id="compose-to" type="text" autocomplete="off" prop:value=move || to.get() prop:readonly=move || read_only.get().is_some()
                    on:input=move |ev| { to.set(event_target_value(&ev)); c_to(); }/>
                <Show when=move || !show_cc.get()>
                    <button type="button" class="link" on:click=move |_| show_cc.set(true)>"Cc/Bcc"</button>
                </Show>
            </label>
            <Show when=move || show_cc.get()>
                <label>"Cc"<input type="text" prop:value=move || cc.get() prop:readonly=move || read_only.get().is_some() on:input={ let c = c_cc.clone(); move |ev| { cc.set(event_target_value(&ev)); c(); } }/></label>
                <label>"Bcc"<input type="text" prop:value=move || bcc.get() prop:readonly=move || read_only.get().is_some() on:input={ let c = c_bcc.clone(); move |ev| { bcc.set(event_target_value(&ev)); c(); } }/></label>
            </Show>
            <Show when=move || !in_thread || edit_subject.get()>
                <label>"Subject"<input id="compose-subject" type="text" prop:value=move || subject.get() prop:readonly=move || read_only.get().is_some() on:input={ let c = c_subj.clone(); move |ev| { subject.set(event_target_value(&ev)); c(); } }/></label>
            </Show>
            <Show when=move || read_only.get().is_none()>
                <div class="toolbar-rte" role="toolbar" aria-label="Formatting">
                    <select class="tool-select" data-tip="Text style" aria-label="Text style"
                        on:mousedown=move |_| save_selection()
                        on:change={ let sync = sync_editor.clone(); move |ev| {
                            let v = event_target_value(&ev);
                            restore_selection();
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
                    <select class="tool-select" data-tip="Text size" aria-label="Text size"
                        on:mousedown=move |_| save_selection()
                        on:change={ let sync = sync_editor.clone(); move |ev| {
                            let v = event_target_value(&ev);
                            restore_selection();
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
                        <button type="button" class="tool" data-tip="Text and background colour" aria-label="Colour"
                            on:mousedown=|ev| ev.prevent_default()
                            on:click=move |_| palette.update(|p| *p = !*p)>
                            <i inner_html=icon("palette")></i>
                        </button>
                        {
                            let sync_editor = sync_editor.clone();
                            view! {
                        <Show when=move || palette.get()>
                            <div class="palette" on:mousedown=|ev| ev.prevent_default()>
                                <div class="palette-col">
                                    <small>"Text colour"</small>
                                    <div class="swatch-grid">
                                        {COLORS.iter().map(|c| {
                                            let sync = sync_editor.clone();
                                            view! { <button type="button" class="swatch-dot" style=format!("background:{c}") data-tip=*c
                                                on:click=move |_| { exec("foreColor", Some(*c)); sync(); palette.set(false); }></button> }
                                        }).collect_view()}
                                    </div>
                                </div>
                                <div class="palette-col">
                                    <small>"Background"</small>
                                    <div class="swatch-grid">
                                        {BACKGROUNDS.iter().map(|c| {
                                            let sync = sync_editor.clone();
                                            view! { <button type="button" class="swatch-dot" style=format!("background:{c}") data-tip=*c
                                                on:click=move |_| { exec("backColor", Some(*c)); sync(); palette.set(false); }></button> }
                                        }).collect_view()}
                                    </div>
                                </div>
                            </div>
                        </Show>
                            }
                        }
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
                    <span class="toolbar-separator"></span>
                    <button type="button" class="tool" data-tip="Attach files" aria-label="Attach files"
                        on:click=move |_| if let Some(i) = file_input.get_untracked() { i.click(); }>
                        <i inner_html=icon("clip")></i>
                    </button>
                    <input type="file" multiple=true hidden=true node_ref=file_input
                        on:change={ let add = add_from_picker.clone(); move |ev| { add(picked_files(&ev)); clear_input(&ev); } }/>
                </div>
            </Show>
            <div class="rte" id="compose-body" node_ref=editor role="textbox" aria-multiline="true" aria-label="Message"
                contenteditable=move || if read_only.get().is_some() { "false" } else { "true" }
                on:input=move |_| sync_input()></div>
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
                <span class="drop-hint">"Drop files here to attach"</span>
                <button class="icon-text push-right" on:click=move |_| if read_only.get_untracked().is_some() { on_close.run(()) } else { discard() }>
                    {move || if read_only.get().is_some() { "Close" } else { "Discard" }}
                </button>
            </div>
        </div>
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

/// Selects (dropdowns) take focus from the editor; keep its selection.
fn save_selection() {
    #[cfg(feature = "hydrate")]
    {
        let range = web_sys::window().and_then(|w| w.get_selection().ok().flatten()).and_then(|s| s.get_range_at(0).ok());
        SAVED_RANGE.with(|r| *r.borrow_mut() = range);
    }
}

fn restore_selection() {
    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::JsCast;
        if let Some(el) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.get_element_by_id("compose-body"))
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

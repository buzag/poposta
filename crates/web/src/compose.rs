//! The composer, used inline for replies and in the compose window.
//! Autosaves to a shared draft every 2 seconds, reports typing presence,
//! sends with a 6-second undo and warns when a colleague replied meanwhile.

use crate::api;
use crate::state::{ctx, ComposeInit, Undo};
use crate::util::{self, icon};
use leptos::prelude::*;
use leptos::task::spawn_local;
use poposta_api_types::*;
use poposta_core::signature;

#[component]
pub fn Composer(init: ComposeInit, #[prop(optional)] inline: bool, on_close: Callback<()>) -> impl IntoView {
    let ctx = ctx();
    let in_thread = init.thread_id.is_some();
    let inbox_id = RwSignal::new(init.inbox_id.clone());
    let from = RwSignal::new(init.from.clone());
    let to = RwSignal::new(init.to.clone());
    let cc = RwSignal::new(init.cc.clone());
    let bcc = RwSignal::new(init.bcc.clone());
    let show_cc = RwSignal::new(!init.cc.is_empty() || !init.bcc.is_empty());
    let subject = RwSignal::new(init.subject.clone());
    let body = RwSignal::new(init.body.clone());
    let signature_id = RwSignal::new(init.signature_id.clone());
    let draft_id = RwSignal::new(init.draft_id.clone());
    let read_only = RwSignal::new(init.read_only_editor.clone());
    let signatures = RwSignal::new(Vec::<Signature>::new());
    let status = RwSignal::new(String::new());
    let conflict = RwSignal::new(None::<SendConflict>);
    let sending = RwSignal::new(false);
    let edit_gen = RwSignal::new(0u64);
    let thread_id = init.thread_id.clone();
    let in_reply_to = init.in_reply_to.clone();
    let seen_latest = init.seen_latest.clone();
    let sig_chosen = init.signature_id.is_some() || init.draft_id.is_some();

    // Signatures for the selected inbox; default to my choice.
    Effect::new(move |_| {
        let id = inbox_id.get();
        spawn_local(async move {
            if let Ok(list) = api::get::<SignatureList>(&format!("/inboxes/{}/signatures", api::enc(&id))).await {
                if !sig_chosen {
                    signature_id.set(list.my_default.clone());
                }
                signatures.set(list.signatures);
            }
        });
    });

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
        move || DraftInput {
            inbox_id: inbox_id.get_untracked(),
            thread_id: thread_id.clone(),
            in_reply_to: in_reply_to.clone(),
            from_address: from.get_untracked(),
            to: to.get_untracked(),
            cc: cc.get_untracked(),
            bcc: bcc.get_untracked(),
            subject: subject.get_untracked(),
            body: body.get_untracked(),
            signature_id: signature_id.get_untracked(),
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
        move || {
            let g = edit_gen.get_untracked() + 1;
            edit_gen.set(g);
            status.set(String::new());
            if let Some(t) = thread_id.clone() {
                ctx.my_presence.set(Some((inbox_id.get_untracked(), Some(t.clone()), Some(Activity::Typing))));
                util::after(4000, move || {
                    if edit_gen.get_untracked() == g {
                        ctx.my_presence.set(Some((inbox_id.get_untracked(), Some(t), Some(Activity::Replying))));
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

    let send = {
        let input = input.clone();
        let seen_latest = seen_latest.clone();
        move |archive: bool, force: bool| {
            if read_only.get_untracked().is_some() || sending.get_untracked() {
                return;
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

    // From options: in a thread, only that inbox; otherwise every inbox I can send from.
    let from_options = {
        let init_inbox = init.inbox_id.clone();
        move || {
            ctx.me.with(|m| {
                m.as_ref()
                    .map(|m| {
                        crate::sendable(m)
                            .into_iter()
                            .filter(|(i, _)| !in_thread || i.id == init_inbox)
                            .flat_map(|(i, addrs)| addrs.into_iter().map(move |a| (i.id.clone(), i.display_name.clone(), a)))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            })
        }
    };
    let sig_preview = move || {
        let id = signature_id.get()?;
        let sig = signatures.with(|s| s.iter().find(|x| x.id == id).cloned())?;
        let me = ctx.me.get()?;
        let inbox = ctx.inbox(&inbox_id.get())?;
        Some(signature::render(&sig.body, &signature::SignatureContext { name: &me.user.name, email: &me.user.email, inbox: &inbox.display_name }))
    };

    let keydown = {
        let send = send.clone();
        move |ev: leptos::ev::KeyboardEvent| {
            if (ev.meta_key() || ev.ctrl_key()) && ev.key() == "Enter" {
                ev.prevent_default();
                send(ev.shift_key(), false);
            }
        }
    };

    let c1 = changed.clone();
    let c2 = changed.clone();
    let c3 = changed.clone();
    let c4 = changed.clone();
    let c5 = changed.clone();
    let c6 = changed.clone();
    let c7 = changed.clone();
    let send_btn = send.clone();
    let send_archive_btn = send.clone();
    let send_force = send.clone();
    let discard_btn = discard.clone();

    view! {
        <div class="reply-form" class:inline=inline on:keydown=keydown>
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
                <select prop:disabled=move || read_only.get().is_some() on:change=move |ev| {
                    let v = event_target_value(&ev);
                    if let Some((iid, addr)) = v.split_once('|') {
                        inbox_id.set(iid.to_string());
                        from.set(addr.to_string());
                        c1();
                    }
                }>
                    {move || from_options().into_iter().map(|(iid, name, addr)| {
                        let selected = addr.eq_ignore_ascii_case(&from.get_untracked());
                        view! { <option value=format!("{iid}|{addr}") selected=selected>{format!("{name} <{addr}>")}</option> }
                    }).collect_view()}
                </select>
            </label>
            <label>"To"
                <input id="compose-to" type="text" autocomplete="off" prop:value=move || to.get() prop:readonly=move || read_only.get().is_some()
                    on:input=move |ev| { to.set(event_target_value(&ev)); c2(); }/>
                <Show when=move || !show_cc.get()>
                    <button type="button" class="link" on:click=move |_| show_cc.set(true)>"Cc/Bcc"</button>
                </Show>
            </label>
            <Show when=move || show_cc.get()>
                <label>"Cc"<input type="text" prop:value=move || cc.get() prop:readonly=move || read_only.get().is_some() on:input={ let c = c3.clone(); move |ev| { cc.set(event_target_value(&ev)); c(); } }/></label>
                <label>"Bcc"<input type="text" prop:value=move || bcc.get() prop:readonly=move || read_only.get().is_some() on:input={ let c = c4.clone(); move |ev| { bcc.set(event_target_value(&ev)); c(); } }/></label>
            </Show>
            <Show when=move || !in_thread>
                <label>"Subject"<input type="text" prop:value=move || subject.get() prop:readonly=move || read_only.get().is_some() on:input={ let c = c5.clone(); move |ev| { subject.set(event_target_value(&ev)); c(); } }/></label>
            </Show>
            <textarea id="compose-body" placeholder="Write your message…" prop:value=move || body.get() prop:readonly=move || read_only.get().is_some()
                on:input=move |ev| { body.set(event_target_value(&ev)); c6(); } aria-label="Message"></textarea>
            {move || sig_preview().map(|s| view! { <pre class="sig-preview">{format!("-- \n{s}")}</pre> })}
            <div class="dialog-actions">
                <button class="primary" title="Send (Ctrl/Cmd+Enter)" prop:disabled=move || read_only.get().is_some() || sending.get()
                    on:click=move |_| send_btn(false, false)><i inner_html=icon("send")></i>"Send"</button>
                <Show when=move || in_thread>
                    <button class="icon-text" title="Send and archive (Ctrl/Cmd+Shift+Enter)" prop:disabled=move || read_only.get().is_some() || sending.get()
                        on:click={ let s = send_archive_btn.clone(); move |_| s(true, false) }>"Send & archive"</button>
                </Show>
                <label class="sig-picker">"Signature"
                    <select prop:disabled=move || read_only.get().is_some() on:change=move |ev| {
                        let v = event_target_value(&ev);
                        signature_id.set(if v.is_empty() { None } else { Some(v) });
                        c7();
                    }>
                        <option value="" selected=move || signature_id.get().is_none()>"No signature"</option>
                        {move || signatures.get().into_iter().map(|s| {
                            let id = s.id.clone();
                            view! { <option value=s.id.clone() selected=move || signature_id.get().as_deref() == Some(id.as_str())>{s.name.clone()}</option> }
                        }).collect_view()}
                    </select>
                </label>
                <span class="save-status">{move || status.get()}</span>
                <button class="icon-text" on:click=move |_| if read_only.get_untracked().is_some() { on_close.run(()) } else { discard_btn() }>
                    {move || if read_only.get().is_some() { "Close" } else { "Discard" }}
                </button>
            </div>
        </div>
    }
}

//! Live updates over one WebSocket per tab (/api/v1/live): mail changes,
//! read state, presence and shared drafts. Heartbeats every 10 seconds.

use crate::state::Ctx;
#[cfg(feature = "hydrate")]
use poposta_api_types::{ClientMsg, ServerMsg, SyncResponse};

#[cfg(feature = "hydrate")]
mod imp {
    use super::*;
    use crate::{api, util};
    use leptos::prelude::*;
    use leptos::task::spawn_local;
    use std::cell::{Cell, RefCell};
    use wasm_bindgen::prelude::*;
    use wasm_bindgen::JsCast;
    use web_sys::{MessageEvent, WebSocket};

    thread_local! {
        static WS: RefCell<Option<WebSocket>> = const { RefCell::new(None) };
        static LAST_INBOX: RefCell<Option<String>> = const { RefCell::new(None) };
        static BACKOFF: Cell<u32> = const { Cell::new(1000) };
    }

    pub fn start(ctx: Ctx) {
        connect(ctx);
        // Send presence immediately on change, and every 10 s.
        Effect::new(move |_| {
            let _ = ctx.my_presence.get();
            send_presence(ctx);
        });
        let handle = gloo_timers::callback::Interval::new(10_000, move || send_presence(ctx));
        handle.forget();
    }

    fn connect(ctx: Ctx) {
        let Some(w) = web_sys::window() else { return };
        let loc = w.location();
        let proto = if loc.protocol().unwrap_or_default() == "https:" { "wss" } else { "ws" };
        let url = format!("{proto}://{}/api/v1/live", loc.host().unwrap_or_default());
        let Ok(ws) = WebSocket::new(&url) else { return };

        let on_msg = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
            if let Some(text) = e.data().as_string() {
                if let Ok(msg) = serde_json::from_str::<ServerMsg>(&text) {
                    handle(ctx, msg);
                }
            }
        });
        ws.set_onmessage(Some(on_msg.as_ref().unchecked_ref()));
        on_msg.forget();

        let on_open = Closure::<dyn FnMut()>::new(move || {
            BACKOFF.with(|b| b.set(1000));
            ctx.online.set(true);
            send_presence(ctx);
        });
        ws.set_onopen(Some(on_open.as_ref().unchecked_ref()));
        on_open.forget();

        let on_close = Closure::<dyn FnMut()>::new(move || {
            ctx.online.set(false);
            WS.with(|w| *w.borrow_mut() = None);
            let delay = BACKOFF.with(|b| {
                let d = b.get();
                b.set((d * 2).min(30_000));
                d
            });
            util::after(delay, move || connect(ctx));
        });
        ws.set_onclose(Some(on_close.as_ref().unchecked_ref()));
        on_close.forget();

        WS.with(|w| *w.borrow_mut() = Some(ws));
    }

    fn handle(ctx: Ctx, msg: ServerMsg) {
        match msg {
            ServerMsg::Hello { token } => {
                // After a reconnect, catch up on what we missed.
                if let Some(prev) = ctx.sync_token.get_untracked() {
                    spawn_local(async move {
                        if let Ok(r) = api::get::<SyncResponse>(&format!("/sync?since={}", api::enc(&prev))).await {
                            if r.reset || !r.changed.is_empty() {
                                ctx.bump_mail();
                                ctx.refresh_me();
                            }
                        }
                    });
                }
                ctx.sync_token.set(Some(token));
            }
            ServerMsg::ThreadsChanged { inbox_id, thread_ids, new_threads } => {
                ctx.last_change.set(Some((inbox_id, thread_ids, new_threads)));
                ctx.bump_mail();
                ctx.refresh_me();
            }
            ServerMsg::ReadChanged { inbox_id, thread_ids } => {
                ctx.last_change.set(Some((inbox_id, thread_ids, vec![])));
                ctx.bump_mail();
                ctx.refresh_me();
            }
            ServerMsg::Presence { inbox_id, thread_id, entries } => {
                let me = ctx.me_id();
                let entries: Vec<_> = entries.into_iter().filter(|e| e.person.id != me).collect();
                ctx.presence.update(|p| {
                    let key = format!("{inbox_id}|{thread_id}");
                    if entries.is_empty() {
                        p.remove(&key);
                    } else {
                        p.insert(key, entries);
                    }
                });
            }
            ServerMsg::DraftChanged { inbox_id, thread_id, .. } => {
                ctx.last_change.set(Some((inbox_id, thread_id.into_iter().collect(), vec![])));
                ctx.bump_mail();
            }
            ServerMsg::DraftTakenOver { draft_id, by } => {
                ctx.taken_over.set(Some((draft_id, by)));
                ctx.bump_mail();
            }
            ServerMsg::SendStatus { status, .. } => {
                if status == "sent" {
                    ctx.toast("Message sent", None);
                } else {
                    ctx.toast("Sending failed — the message is kept in Drafts", None);
                }
                ctx.bump_mail();
                ctx.refresh_me();
            }
            ServerMsg::MembershipChanged => {
                // Lists over all mailboxes gain or lose one.
                ctx.bump_mail();
                ctx.refresh_me();
            }
            ServerMsg::Online { people } => {
                let me = ctx.me_id();
                ctx.online_people.set(people.into_iter().filter(|p| p.id != me).collect());
            }
        }
    }

    fn send(msg: &ClientMsg) {
        let Ok(text) = serde_json::to_string(msg) else { return };
        WS.with(|w| {
            if let Some(ws) = w.borrow().as_ref() {
                if ws.ready_state() == WebSocket::OPEN {
                    let _ = ws.send_with_str(&text);
                }
            }
        });
    }

    fn send_presence(ctx: Ctx) {
        let current = ctx.my_presence.get_untracked();
        let prev = LAST_INBOX.with(|l| l.borrow().clone());
        match current {
            Some((inbox, thread, activity)) => {
                if let Some(p) = prev.filter(|p| *p != inbox) {
                    send(&ClientMsg::Presence { inbox_id: p, thread_id: None, activity: None });
                }
                LAST_INBOX.with(|l| *l.borrow_mut() = Some(inbox.clone()));
                send(&ClientMsg::Presence { inbox_id: inbox, thread_id: thread, activity });
            }
            None => {
                if let Some(p) = prev {
                    send(&ClientMsg::Presence { inbox_id: p, thread_id: None, activity: None });
                }
                LAST_INBOX.with(|l| *l.borrow_mut() = None);
            }
        }
    }
}

pub fn start(ctx: Ctx) {
    #[cfg(feature = "hydrate")]
    imp::start(ctx);
    #[cfg(not(feature = "hydrate"))]
    let _ = ctx;
}

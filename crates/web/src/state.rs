//! App-wide client state, shared through context. All handles are Copy.

use crate::api;
use leptos::prelude::*;
use leptos::task::spawn_local;
use poposta_api_types::*;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq)]
pub enum Undo {
    Action(String),
    /// Discarded drafts, one token each.
    Drafts(Vec<String>),
    Send(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Toast {
    pub id: u64,
    pub text: String,
    pub undo: Option<Undo>,
}

/// Keyboard commands dispatched to whichever page is showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmd {
    Next,
    Prev,
    Open,
    Back,
    Archive,
    ReplyAll,
    ReplySender,
    Forward,
    MarkRead,
    MarkUnread,
    Star,
    Trash,
    Select,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Dialog {
    NewLabel(String),
    /// (inbox id, label id)
    EditLabel(String, String),
    /// The user's custom signature for an inbox.
    Signature(String),
    Shortcuts,
    Notifications,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct ComposeInit {
    pub inbox_id: String,
    pub thread_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub from: String,
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
    pub draft_id: Option<String>,
    pub seen_latest: Option<String>,
    pub read_only_editor: Option<Person>,
    pub attachments: Vec<OutgoingAttachment>,
    /// Quoted original appended under the signature (replies and forwards).
    pub quote: Option<String>,
}

impl ComposeInit {
    pub fn from_draft(d: &DraftInfo) -> Self {
        ComposeInit {
            inbox_id: d.inbox_id.clone(),
            thread_id: d.thread_id.clone(),
            in_reply_to: d.in_reply_to.clone(),
            from: d.from_address.clone(),
            to: d.to.clone(),
            cc: d.cc.clone(),
            bcc: d.bcc.clone(),
            subject: d.subject.clone(),
            body: d.body.clone(),
            draft_id: Some(d.id.clone()),
            seen_latest: None,
            read_only_editor: None,
            attachments: d.attachments.clone(),
            quote: None,
        }
    }
}

/// An in-app "Are you sure?" question (browsers may block window.confirm).
#[derive(Clone)]
pub struct ConfirmReq {
    pub title: String,
    pub message: String,
    /// Label of the confirming button, e.g. "Delete".
    pub action: String,
    pub on_yes: StoredValue<Option<Box<dyn Fn()>>, LocalStorage>,
}

/// Where someone was in the Overview when they opened a conversation.
#[derive(Clone)]
pub struct OverviewSpot {
    pub shown: Overview,
    pub filter: Option<OverviewStatus>,
    pub expanded: HashSet<String>,
    pub scroll: f64,
}

#[derive(Clone, Copy)]
pub struct Ctx {
    pub me: RwSignal<Option<Me>>,
    pub me_version: RwSignal<u64>,
    pub mail_version: RwSignal<u64>,
    /// (inbox id, changed thread ids, new thread ids) of the latest change.
    pub last_change: RwSignal<Option<(String, Vec<String>, Vec<String>)>>,
    /// "inbox|thread" -> who is active there (others only).
    pub presence: RwSignal<HashMap<String, Vec<PresenceEntry>>>,
    pub my_presence: RwSignal<Option<(String, Option<String>, Option<Activity>)>>,
    pub toasts: RwSignal<Vec<Toast>>,
    pub toast_seq: RwSignal<u64>,
    pub compose: RwSignal<Option<ComposeInit>>,
    /// Bumped to make the open compose window full screen again.
    pub compose_full: RwSignal<u64>,
    /// Bumped when a discarded or sent draft came back.
    pub draft_restored: RwSignal<u64>,
    /// Data requests in flight (the loading indicator).
    pub loading: RwSignal<u32>,
    /// Bumped by the New contact button (the address book opens its form).
    pub new_contact: RwSignal<u64>,
    /// Others signed in with the app open (who share a mailbox with me).
    pub online_people: RwSignal<Vec<Person>>,
    /// The profile-picture editor is open.
    pub avatar_editor: RwSignal<bool>,
    /// A picture dropped on your avatar, waiting for the editor (object URL).
    pub avatar_drop: RwSignal<Option<String>>,
    /// The mailbox activity log is shown (remembered as pref "activity").
    pub activity_open: RwSignal<bool>,
    pub command: RwSignal<(u64, Option<Cmd>)>,
    pub taken_over: RwSignal<Option<(String, Person)>>,
    pub dialog: RwSignal<Option<Dialog>>,
    pub online: RwSignal<bool>,
    pub sync_token: RwSignal<Option<String>>,
    /// The list the user came from (for Back) and its thread order (for prev/next).
    pub last_list: RwSignal<Option<String>>,
    pub thread_order: RwSignal<Vec<(String, String)>>,
    pub overview_spot: RwSignal<Option<OverviewSpot>>,
    /// "system" | "light" | "dark"
    pub theme: RwSignal<String>,
    /// "side" (rail) | "top" (horizontal tab bar)
    pub nav_mode: RwSignal<String>,
    /// "page" (a conversation replaces the list) | "pane" (list left, conversation right)
    pub reading: RwSignal<String>,
    /// After archive, trash, spam or send & archive: "next" conversation | "list"
    pub after_archive: RwSignal<String>,
    pub confirm: RwSignal<Option<ConfirmReq>>,
}

impl Ctx {
    pub fn new() -> Self {
        Ctx {
            me: RwSignal::new(None),
            me_version: RwSignal::new(0),
            mail_version: RwSignal::new(0),
            last_change: RwSignal::new(None),
            presence: RwSignal::new(HashMap::new()),
            my_presence: RwSignal::new(None),
            toasts: RwSignal::new(vec![]),
            loading: RwSignal::new(0),
            new_contact: RwSignal::new(0),
            online_people: RwSignal::new(vec![]),
            avatar_editor: RwSignal::new(false),
            avatar_drop: RwSignal::new(None),
            activity_open: RwSignal::new(false),
            toast_seq: RwSignal::new(0),
            compose: RwSignal::new(None),
            compose_full: RwSignal::new(0),
            draft_restored: RwSignal::new(0),
            command: RwSignal::new((0, None)),
            taken_over: RwSignal::new(None),
            dialog: RwSignal::new(None),
            confirm: RwSignal::new(None),
            online: RwSignal::new(false),
            sync_token: RwSignal::new(None),
            last_list: RwSignal::new(None),
            thread_order: RwSignal::new(vec![]),
            overview_spot: RwSignal::new(None),
            theme: RwSignal::new("system".into()),
            nav_mode: RwSignal::new("side".into()),
            reading: RwSignal::new("page".into()),
            after_archive: RwSignal::new("next".into()),
        }
    }

    pub fn toast(&self, text: impl Into<String>, undo: Option<Undo>) {
        let id = self.toast_seq.get_untracked() + 1;
        self.toast_seq.set(id);
        self.toasts.update(|t| {
            t.retain(|x| x.undo.is_some() && x.id + 3 > id);
            t.push(Toast { id, text: text.into(), undo: undo.clone() });
        });
        let toasts = self.toasts;
        let ms = if undo.is_some() { 6_000 } else { 3_500 };
        crate::util::after(ms, move || toasts.update(|t| t.retain(|x| x.id != id)));
    }

    pub fn error(&self, e: &api::ApiErr) {
        self.toast(e.message.clone(), None);
    }

    pub fn dispatch(&self, cmd: Cmd) {
        self.command.update(|c| *c = (c.0 + 1, Some(cmd)));
    }

    /// Asks for confirmation in a modal; `on_yes` runs only if confirmed.
    pub fn ask(&self, title: impl Into<String>, message: impl Into<String>, action: impl Into<String>, on_yes: impl Fn() + 'static) {
        self.confirm.set(Some(ConfirmReq {
            title: title.into(),
            message: message.into(),
            action: action.into(),
            on_yes: StoredValue::new_local(Some(Box::new(on_yes) as Box<dyn Fn()>)),
        }));
    }

    pub fn refresh_me(&self) {
        self.me_version.update(|v| *v += 1);
    }

    pub fn bump_mail(&self) {
        self.mail_version.update(|v| *v += 1);
    }

    pub fn inbox(&self, id_or_slug: &str) -> Option<InboxInfo> {
        self.me.with(|m| {
            m.as_ref()
                .and_then(|m| m.inboxes.iter().find(|i| i.id == id_or_slug || i.slug == id_or_slug).cloned())
        })
    }

    /// Theme / menu mode: saved in localStorage and mirrored on <html> as
    /// data-theme / data-nav (an inline script applies them before paint).
    pub fn set_pref(&self, key: &str, value: &str) {
        match key {
            "theme" => self.theme.set(value.to_string()),
            "reading" => self.reading.set(value.to_string()),
            "after_archive" => self.after_archive.set(value.to_string()),
            _ => self.nav_mode.set(value.to_string()),
        }
        crate::util::set_pref(key, value);
    }

    pub fn me_id(&self) -> String {
        self.me.with_untracked(|m| m.as_ref().map(|m| m.user.id.clone()).unwrap_or_default())
    }

    pub fn active_on(&self, inbox_id: &str, thread_id: &str) -> Option<Vec<PresenceEntry>> {
        let key = format!("{inbox_id}|{thread_id}");
        self.presence.with(|p| p.get(&key).cloned())
    }

    /// Applies an action to threads and shows an Undo toast.
    pub fn act(&self, inbox_id: String, thread_ids: Vec<String>, action: ThreadAction) {
        let ctx = *self;
        spawn_local(async move {
            let req = ActionRequest { inbox_id, thread_ids, action };
            match api::post::<_, ActionResult>("/threads/actions", &req).await {
                Ok(r) => {
                    ctx.toast(r.message, r.undo_token.map(Undo::Action));
                    ctx.bump_mail();
                    ctx.refresh_me();
                }
                Err(e) => ctx.error(&e),
            }
        });
    }

    pub fn run_undo(&self, undo: Undo, toast_id: u64) {
        let ctx = *self;
        self.toasts.update(|t| t.retain(|x| x.id != toast_id));
        spawn_local(async move {
            match undo {
                Undo::Action(token) => match api::post::<_, ActionResult>(&format!("/undo/{token}"), &()).await {
                    Ok(r) => {
                        ctx.toast(r.message, None);
                        ctx.bump_mail();
                        ctx.refresh_me();
                    }
                    Err(e) => ctx.error(&e),
                },
                Undo::Drafts(tokens) => {
                    let n = tokens.len();
                    let mut failed = None;
                    for token in tokens {
                        if let Err(e) = api::post::<_, ActionResult>(&format!("/undo/{token}"), &()).await {
                            failed = Some(e);
                        }
                    }
                    match failed {
                        Some(e) => ctx.error(&e),
                        None => ctx.toast(if n == 1 { "Draft restored".to_string() } else { format!("{n} drafts restored") }, None),
                    }
                    ctx.draft_restored.update(|v| *v += 1);
                    ctx.bump_mail();
                    ctx.refresh_me();
                }
                Undo::Send(id) => match api::delete::<UndoSendResult>(&format!("/messages/{id}")).await {
                    Ok(r) => {
                        ctx.toast("Sending undone", None);
                        ctx.draft_restored.update(|v| *v += 1);
                        if r.draft.thread_id.is_none() {
                            ctx.compose.set(Some(ComposeInit::from_draft(&r.draft)));
                        }
                        ctx.bump_mail();
                    }
                    Err(e) => ctx.error(&e),
                },
            }
        });
    }
}

pub fn ctx() -> Ctx {
    expect_context::<Ctx>()
}

pub const LABEL_PALETTE: [(&str, &str); 4] = [("#dcefeb", "#245c50"), ("#eae3f7", "#604a89"), ("#fae9d8", "#85552d"), ("#e4edf7", "#3d5e83")];

pub fn label_style(color: i32) -> String {
    let (bg, fg) = LABEL_PALETTE[(color.rem_euclid(4)) as usize];
    format!("--tag-bg:{bg};--tag-fg:{fg}")
}

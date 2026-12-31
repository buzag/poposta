//! Thread actions. Applied at once; each returns an undo token valid for
//! 6 seconds. Mailbox changes are shared by the inbox (archiving is for
//! everyone); read state is personal.

use crate::access::{self, Boxes, InboxRow};
use crate::admin::audit;
use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError};
use crate::readstate;
use crate::AppState;
use axum::extract::{Path, State};
use axum::Json;
use chrono::{DateTime, Utc};
use poposta_api_types::{ActionRequest, ActionResult, LabelInput, Role, ThreadAction};
use poposta_stalwart::s;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use uuid::Uuid;

const UNDO_SECONDS: i64 = 6;
/// Grace for network latency on the undo click.
const UNDO_GRACE: i64 = 3;

#[derive(Serialize, Deserialize, Default)]
struct Inverse {
    /// email id -> (mailbox ids, keywords) before the action.
    #[serde(default)]
    emails: Vec<(String, Vec<String>, Vec<String>)>,
    /// thread id -> previous assignee.
    #[serde(default)]
    assignments: Vec<(String, Option<Uuid>)>,
    #[serde(default)]
    mark_read: Vec<String>,
    #[serde(default)]
    mark_unread: Vec<String>,
    #[serde(default)]
    threads: Vec<String>,
    /// Discarded drafts, as whole database rows.
    #[serde(default)]
    drafts: Vec<Value>,
}

type EmailRow = (String, String, Vec<String>, Vec<String>, bool);

async fn thread_emails(s: &AppState, inbox: Uuid, threads: &[String]) -> ApiResult<Vec<EmailRow>> {
    Ok(sqlx::query_as(
        "SELECT email_id, thread_id, mailbox_ids, keywords, is_sent FROM mail_index
         WHERE inbox_id = $1 AND thread_id = ANY($2) AND NOT is_draft",
    )
    .bind(inbox)
    .bind(threads)
    .fetch_all(&s.db)
    .await?)
}

fn map_of(ids: &BTreeSet<String>) -> Value {
    Value::Object(ids.iter().map(|i| (i.clone(), Value::Bool(true))).collect())
}

/// Computes the new mailbox set for one message; None = unchanged.
fn new_mailboxes(action: &ThreadAction, b: &Boxes, current: &[String], is_sent: bool) -> Option<BTreeSet<String>> {
    let cur: BTreeSet<String> = current.iter().cloned().collect();
    let mut next = cur.clone();
    let home = if is_sent { b.sent.clone() } else { b.inbox.clone() };
    match action {
        ThreadAction::Archive => {
            next.remove(&b.inbox);
        }
        ThreadAction::MoveToInbox => {
            next.remove(&b.archive);
            next.remove(&b.trash);
            next.remove(&b.junk);
            if !is_sent {
                next.insert(b.inbox.clone());
            } else if next.is_empty() {
                next.insert(b.sent.clone());
            }
        }
        ThreadAction::Trash => next = BTreeSet::from([b.trash.clone()]),
        ThreadAction::Untrash | ThreadAction::NotSpam => next = BTreeSet::from([home]),
        ThreadAction::Spam => next = BTreeSet::from([b.junk.clone()]),
        ThreadAction::AddLabel { label_id } => {
            next.insert(label_id.clone());
        }
        ThreadAction::RemoveLabel { label_id } => {
            next.remove(label_id);
        }
        _ => return None,
    }
    if next.is_empty() {
        next.insert(b.archive.clone());
    } else if next.len() > 1 {
        next.remove(&b.archive);
    }
    (next != cur).then_some(next)
}

fn describe(a: &ThreadAction, n: usize) -> String {
    let what = if n == 1 { "Conversation".to_string() } else { format!("{n} conversations") };
    match a {
        ThreadAction::Read => format!("{what} marked as read"),
        ThreadAction::Unread => format!("{what} marked as unread"),
        ThreadAction::Archive => format!("{what} archived"),
        ThreadAction::MoveToInbox => format!("{what} moved to Inbox"),
        ThreadAction::Trash => format!("{what} moved to Trash"),
        ThreadAction::Untrash => format!("{what} restored"),
        ThreadAction::Spam => format!("{what} marked as spam"),
        ThreadAction::NotSpam => format!("{what} moved to Inbox"),
        ThreadAction::DeleteForever => format!("{what} deleted forever"),
        ThreadAction::Star => format!("{what} starred"),
        ThreadAction::Unstar => format!("{what} unstarred"),
        ThreadAction::AddLabel { .. } => "Label added".into(),
        ThreadAction::RemoveLabel { .. } => "Label removed".into(),
        ThreadAction::Assign { assignee_id: Some(_) } => "Assigned".into(),
        ThreadAction::Assign { assignee_id: None } => "Unassigned".into(),
        ThreadAction::Take => "Assigned to you".into(),
    }
}

fn audit_name(a: &ThreadAction) -> &'static str {
    match a {
        ThreadAction::Read => "thread.read",
        ThreadAction::Unread => "thread.unread",
        ThreadAction::Archive => "thread.archived",
        ThreadAction::MoveToInbox => "thread.inbox",
        ThreadAction::Trash => "thread.trashed",
        ThreadAction::Untrash => "thread.untrashed",
        ThreadAction::Spam => "thread.spam",
        ThreadAction::NotSpam => "thread.not_spam",
        ThreadAction::DeleteForever => "thread.deleted",
        ThreadAction::Star => "thread.starred",
        ThreadAction::Unstar => "thread.unstarred",
        ThreadAction::AddLabel { .. } => "thread.labeled",
        ThreadAction::RemoveLabel { .. } => "thread.unlabeled",
        ThreadAction::Assign { .. } | ThreadAction::Take => "thread.assigned",
    }
}

pub async fn apply(State(s): State<AppState>, user: CurrentUser, Json(req): Json<ActionRequest>) -> ApiResult<Json<ActionResult>> {
    let min = match req.action {
        ThreadAction::Read | ThreadAction::Unread => Role::Viewer,
        // Deleting forever: Managers only (Users move mail to Trash).
        ThreadAction::DeleteForever => Role::Manager,
        _ => Role::User,
    };
    let (inbox, _) = access::require(&s.db, &user, &req.inbox_id, min).await?;
    if req.thread_ids.is_empty() {
        return Err(AppError::BadRequest("No conversations selected".into()));
    }
    if req.thread_ids.len() > 1000 {
        return Err(AppError::BadRequest("At most 1000 conversations at once".into()));
    }
    let threads = req.thread_ids.clone();
    let result = run(&s, &user, &inbox, &req.action, &threads).await?;
    Ok(Json(result))
}

pub(crate) async fn run(s: &AppState, user: &CurrentUser, inbox: &InboxRow, action: &ThreadAction, threads: &[String]) -> ApiResult<ActionResult> {
    let mut inverse = Inverse { threads: threads.to_vec(), ..Default::default() };
    let mut mail_changed = false;
    let mut note: Option<String> = None;

    match action {
        ThreadAction::Read | ThreadAction::Unread => {
            let was_read = readstate::read_threads(&s.db, user.id, inbox.id, threads).await?;
            if matches!(action, ThreadAction::Read) {
                inverse.mark_unread = threads.iter().filter(|t| !was_read.contains(t)).cloned().collect();
                readstate::mark_threads_read(&s.db, user.id, inbox.id, threads).await?;
            } else {
                inverse.mark_read = was_read;
                readstate::mark_threads_unread(&s.db, user.id, inbox.id, threads).await?;
            }
            s.hub.read_changed(user.id, inbox.id, threads.to_vec()).await;
        }
        ThreadAction::Assign { assignee_id } => {
            let assignee = match assignee_id {
                Some(a) => {
                    let id = Uuid::parse_str(a).map_err(|_| AppError::BadRequest("Bad assignee".into()))?;
                    access::role_in(&s.db, id, inbox.id)
                        .await?
                        .ok_or_else(|| AppError::BadRequest("Assignee is not a member of this inbox".into()))?;
                    Some(id)
                }
                None => None,
            };
            for t in threads {
                let prev: Option<(Uuid,)> = sqlx::query_as("SELECT assignee_id FROM assignments WHERE inbox_id = $1 AND thread_id = $2")
                    .bind(inbox.id)
                    .bind(t)
                    .fetch_optional(&s.db)
                    .await?;
                inverse.assignments.push((t.clone(), prev.map(|p| p.0)));
                set_assignee(s, inbox.id, t, assignee, user.id).await?;
            }
            s.hub.threads_changed(inbox.id, threads.to_vec(), vec![]).await;
        }
        ThreadAction::Take => {
            let [t] = threads else {
                return Err(AppError::BadRequest("Take one conversation at a time".into()));
            };
            if thread_emails(s, inbox.id, threads).await?.is_empty() {
                return Err(AppError::NotFound("Conversation not found".into()));
            }
            if let Some((id, name)) = take(&s.db, inbox.id, t, user.id).await? {
                if id != user.id {
                    return Err(AppError::Conflict(format!("{name} already took this")));
                }
                return Ok(ActionResult { undo_token: None, message: "Already assigned to you".into() });
            }
            inverse.assignments.push((t.clone(), None));
            s.hub.threads_changed(inbox.id, threads.to_vec(), vec![]).await;
        }
        ThreadAction::DeleteForever => {
            let rows: Vec<(String, Vec<String>, DateTime<Utc>)> = sqlx::query_as(
                "SELECT email_id, mailbox_ids, received_at FROM mail_index WHERE inbox_id = $1 AND thread_id = ANY($2) AND NOT is_draft",
            )
            .bind(inbox.id)
            .bind(threads)
            .fetch_all(&s.db)
            .await?;
            let boxes = access::boxes(&s.db, inbox.id).await?;
            if !rows.iter().all(|r| r.1.iter().all(|m| *m == boxes.trash || *m == boxes.junk)) {
                return Err(AppError::BadRequest("Only conversations in Trash or Spam can be deleted forever".into()));
            }
            // The retention rule keeps mail for a while after it was sent or received.
            let days = crate::retention::days_for(&s.db, inbox.id).await?;
            let now = Utc::now();
            let (deletable, kept): (Vec<_>, Vec<_>) = rows.iter().partition(|r| crate::retention::kept_until(r.2, days) <= now);
            if let Some(until) = kept.iter().map(|r| crate::retention::kept_until(r.2, days)).max() {
                let date = until.format("%Y-%m-%d");
                if deletable.is_empty() {
                    return Err(AppError::BadRequest(format!(
                        "Mail is kept at least {days} days after it was sent or received (retention rule), so this can be deleted forever from {date}. Until then it stays here."
                    )));
                }
                note = Some(format!("{} messages deleted forever; {} kept until {date} by the retention rule", deletable.len(), kept.len()));
            }
            let deletable: Vec<String> = deletable.into_iter().map(|r| r.0.clone()).collect();
            let r = s
                .st
                .jmap(vec![json!(["Email/set", {"accountId": inbox.account()?, "destroy": deletable}, "0"])])
                .await?;
            r.set_ok("0")?;
            mail_changed = true;
        }
        ThreadAction::Star | ThreadAction::Unstar => {
            let rows = thread_emails(s, inbox.id, threads).await?;
            let on = matches!(action, ThreadAction::Star);
            let mut upd = Map::new();
            for (id, _, mb, kw, _) in &rows {
                inverse.emails.push((id.clone(), mb.clone(), kw.clone()));
                upd.insert(id.clone(), json!({"keywords/$flagged": if on { Value::Bool(true) } else { Value::Null }}));
            }
            email_set(s, inbox, upd).await?;
            mail_changed = true;
        }
        _ => {
            let boxes = access::boxes(&s.db, inbox.id).await?;
            if let ThreadAction::AddLabel { label_id } | ThreadAction::RemoveLabel { label_id } = action {
                if boxes.is_system(label_id) {
                    return Err(AppError::BadRequest("Not a label".into()));
                }
            }
            let rows = thread_emails(s, inbox.id, threads).await?;
            let mut upd = Map::new();
            for (id, _, mb, kw, is_sent) in &rows {
                if let Some(next) = new_mailboxes(action, &boxes, mb, *is_sent) {
                    inverse.emails.push((id.clone(), mb.clone(), kw.clone()));
                    // Patch only the mailboxes that change, so quick successive
                    // actions (e.g. ticking two labels) never overwrite each other.
                    let cur: BTreeSet<String> = mb.iter().cloned().collect();
                    let mut patch = Map::new();
                    for added in next.difference(&cur) {
                        patch.insert(format!("mailboxIds/{added}"), Value::Bool(true));
                    }
                    for removed in cur.difference(&next) {
                        patch.insert(format!("mailboxIds/{removed}"), Value::Null);
                    }
                    upd.insert(id.clone(), Value::Object(patch));
                }
            }
            email_set(s, inbox, upd).await?;
            mail_changed = true;
        }
    }

    if mail_changed {
        crate::mailindex::sync_inbox(s, inbox).await?;
    }
    for t in threads {
        audit(&s.db, Some(user.id), Some(inbox.id), audit_name(action), Some(t), None, "web").await?;
    }

    let undoable = !matches!(action, ThreadAction::DeleteForever);
    let undo_token = if undoable {
        Some(save_undo(&s.db, user.id, inbox.id, &inverse).await?)
    } else {
        None
    };
    Ok(ActionResult { undo_token, message: note.unwrap_or_else(|| describe(action, threads.len())) })
}

/// Keeps what it takes to reverse an action; returns the undo token.
async fn save_undo(db: &sqlx::PgPool, user: Uuid, inbox: Uuid, inverse: &Inverse) -> ApiResult<String> {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO undo_actions (id, user_id, inbox_id, inverse_ops, expires_at)
         VALUES ($1, $2, $3, $4, now() + make_interval(secs => $5))",
    )
    .bind(id)
    .bind(user)
    .bind(inbox)
    .bind(sqlx::types::Json(inverse))
    .bind((UNDO_SECONDS + UNDO_GRACE) as f64)
    .execute(db)
    .await?;
    Ok(id.to_string())
}

/// The undo token of a discarded draft (its database row).
pub(crate) async fn save_draft_undo(db: &sqlx::PgPool, user: Uuid, inbox: Uuid, draft: Value) -> ApiResult<String> {
    save_undo(db, user, inbox, &Inverse { drafts: vec![draft], ..Default::default() }).await
}

async fn email_set(s: &AppState, inbox: &InboxRow, upd: Map<String, Value>) -> ApiResult<()> {
    if upd.is_empty() {
        return Ok(());
    }
    let r = s
        .st
        .jmap(vec![json!(["Email/set", {"accountId": inbox.account()?, "update": upd}, "0"])])
        .await?;
    r.set_ok("0")?;
    Ok(())
}

/// Assigns the conversation to `user` unless someone has it: then returns who.
/// Someone who has left the mailbox doesn't count.
/// One statement decides, so of two people clicking at once only one gets it.
async fn take(db: &sqlx::PgPool, inbox: Uuid, thread: &str, user: Uuid) -> ApiResult<Option<(Uuid, String)>> {
    let done = sqlx::query(&format!(
        "INSERT INTO assignments AS a (inbox_id, thread_id, assignee_id, assigned_by, at) VALUES ($1, $2, $3, $3, now())
         ON CONFLICT (inbox_id, thread_id) DO UPDATE SET assignee_id = $3, assigned_by = $3, at = now() WHERE NOT {}",
        access::ASSIGNEE_IS_MEMBER
    ))
    .bind(inbox)
    .bind(thread)
    .bind(user)
    .execute(db)
    .await?;
    if done.rows_affected() == 1 {
        return Ok(None);
    }
    let holder: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT u.id, u.name FROM assignments a JOIN users u ON u.id = a.assignee_id WHERE a.inbox_id = $1 AND a.thread_id = $2",
    )
    .bind(inbox)
    .bind(thread)
    .fetch_optional(db)
    .await?;
    // Unassigned again in between: say so instead of guessing.
    holder.map(Some).ok_or_else(|| AppError::Conflict("Someone just changed this conversation, try again".into()))
}

async fn set_assignee(s: &AppState, inbox: Uuid, thread: &str, assignee: Option<Uuid>, by: Uuid) -> ApiResult<()> {
    match assignee {
        Some(a) => {
            sqlx::query(
                "INSERT INTO assignments (inbox_id, thread_id, assignee_id, assigned_by, at) VALUES ($1, $2, $3, $4, now())
                 ON CONFLICT (inbox_id, thread_id) DO UPDATE SET assignee_id = $3, assigned_by = $4, at = now()",
            )
            .bind(inbox)
            .bind(thread)
            .bind(a)
            .bind(by)
            .execute(&s.db)
            .await?;
        }
        None => {
            sqlx::query("DELETE FROM assignments WHERE inbox_id = $1 AND thread_id = $2")
                .bind(inbox)
                .bind(thread)
                .execute(&s.db)
                .await?;
        }
    }
    Ok(())
}

pub async fn undo(State(s): State<AppState>, user: CurrentUser, Path(token): Path<String>) -> ApiResult<Json<ActionResult>> {
    let id = Uuid::parse_str(&token).map_err(|_| AppError::BadRequest("Bad undo token".into()))?;
    undo_by_id(&s, &user, id).await?;
    Ok(Json(ActionResult { undo_token: None, message: "Action undone".into() }))
}

/// Reverses an action by its undo token (also used when a Send & archive
/// is undone).
pub(crate) async fn undo_by_id(s: &AppState, user: &CurrentUser, id: Uuid) -> ApiResult<()> {
    let row: Option<(Uuid, sqlx::types::Json<Inverse>)> = sqlx::query_as(
        "DELETE FROM undo_actions WHERE id = $1 AND user_id = $2 AND expires_at > now() RETURNING inbox_id, inverse_ops",
    )
    .bind(id)
    .bind(user.id)
    .fetch_optional(&s.db)
    .await?;
    let (inbox_id, inv) = row.ok_or_else(|| AppError::Conflict("Too late to undo".into()))?;
    let inv = inv.0;
    let need = if inv.drafts.is_empty() { Role::Viewer } else { Role::Drafter };
    let (inbox, _) = access::require(&s.db, user, &inbox_id.to_string(), need).await?;

    for d in &inv.drafts {
        crate::send::restore_draft(s, &inbox, d).await?;
    }
    if !inv.emails.is_empty() {
        let mut upd = Map::new();
        for (id, mb, kw) in &inv.emails {
            let keywords: Map<String, Value> = kw.iter().map(|k| (k.clone(), Value::Bool(true))).collect();
            upd.insert(
                id.clone(),
                json!({"mailboxIds": map_of(&mb.iter().cloned().collect()), "keywords": Value::Object(keywords)}),
            );
        }
        email_set(s, &inbox, upd).await?;
        crate::mailindex::sync_inbox(s, &inbox).await?;
    }
    for (t, prev) in &inv.assignments {
        set_assignee(s, inbox.id, t, *prev, user.id).await?;
    }
    if !inv.assignments.is_empty() {
        s.hub.threads_changed(inbox.id, inv.threads.clone(), vec![]).await;
    }
    if !inv.mark_read.is_empty() {
        readstate::mark_threads_read(&s.db, user.id, inbox.id, &inv.mark_read).await?;
    }
    if !inv.mark_unread.is_empty() {
        readstate::mark_threads_unread(&s.db, user.id, inbox.id, &inv.mark_unread).await?;
    }
    if !inv.mark_read.is_empty() || !inv.mark_unread.is_empty() {
        s.hub.read_changed(user.id, inbox.id, inv.threads.clone()).await;
    }
    for t in &inv.threads {
        audit(&s.db, Some(user.id), Some(inbox.id), "action.undone", Some(t), None, "web").await?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Labels (JMAP mailboxes; colours in our database)
// ---------------------------------------------------------------------------

pub async fn create_label(
    State(s): State<AppState>,
    user: CurrentUser,
    Path(inbox_ref): Path<String>,
    Json(req): Json<LabelInput>,
) -> ApiResult<Json<poposta_api_types::LabelInfo>> {
    let (inbox, _) = access::require(&s.db, &user, &inbox_ref, Role::User).await?;
    let name = req.name.trim();
    if name.is_empty() || name.len() > 60 {
        return Err(AppError::BadRequest("Enter a label name (up to 60 characters)".into()));
    }
    let exists: Option<(String,)> = sqlx::query_as("SELECT mailbox_id FROM mailboxes WHERE inbox_id = $1 AND lower(name) = lower($2)")
        .bind(inbox.id)
        .bind(name)
        .fetch_optional(&s.db)
        .await?;
    if exists.is_some() {
        return Err(AppError::Conflict("A label with that name already exists".into()));
    }
    let r = s
        .st
        .jmap(vec![json!(["Mailbox/set", {"accountId": inbox.account()?, "create": {"l": {"name": name}}}, "0"])])
        .await?;
    let id = s_(&r.set_ok("0")?["created"]["l"]["id"]);
    sqlx::query("INSERT INTO label_colors (inbox_id, label_id, color) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING")
        .bind(inbox.id)
        .bind(&id)
        .bind(req.color.rem_euclid(4))
        .execute(&s.db)
        .await?;
    crate::mailindex::sync_inbox(&s, &inbox).await?;
    audit(&s.db, Some(user.id), Some(inbox.id), "label.created", None, Some(name), "web").await?;
    s.hub.threads_changed(inbox.id, vec![], vec![]).await;
    Ok(Json(poposta_api_types::LabelInfo { id, name: name.to_string(), color: req.color.rem_euclid(4), unread: 0, total: 0, open: 0, open_unread: 0 }))
}

fn s_(v: &Value) -> String {
    s(v)
}

/// Rename a label and/or change its colour.
pub async fn update_label(
    State(s): State<AppState>,
    user: CurrentUser,
    Path((inbox_ref, label)): Path<(String, String)>,
    Json(req): Json<LabelInput>,
) -> ApiResult<Json<ActionResult>> {
    let (inbox, _) = access::require(&s.db, &user, &inbox_ref, Role::User).await?;
    let boxes = access::boxes(&s.db, inbox.id).await?;
    if boxes.is_system(&label) {
        return Err(AppError::BadRequest("Not a label".into()));
    }
    let name = req.name.trim();
    if name.is_empty() || name.len() > 60 {
        return Err(AppError::BadRequest("Enter a label name (up to 60 characters)".into()));
    }
    let clash: Option<(String,)> = sqlx::query_as(
        "SELECT mailbox_id FROM mailboxes WHERE inbox_id = $1 AND lower(name) = lower($2) AND mailbox_id <> $3",
    )
    .bind(inbox.id)
    .bind(name)
    .bind(&label)
    .fetch_optional(&s.db)
    .await?;
    if clash.is_some() {
        return Err(AppError::Conflict("A label with that name already exists".into()));
    }
    let r = s
        .st
        .jmap(vec![json!(["Mailbox/set", {"accountId": inbox.account()?, "update": {&label: {"name": name}}}, "0"])])
        .await?;
    r.set_ok("0")?;
    sqlx::query(
        "INSERT INTO label_colors (inbox_id, label_id, color) VALUES ($1, $2, $3)
         ON CONFLICT (inbox_id, label_id) DO UPDATE SET color = $3",
    )
    .bind(inbox.id)
    .bind(&label)
    .bind(req.color.rem_euclid(4))
    .execute(&s.db)
    .await?;
    crate::mailindex::sync_inbox(&s, &inbox).await?;
    audit(&s.db, Some(user.id), Some(inbox.id), "label.updated", None, Some(name), "web").await?;
    s.hub.threads_changed(inbox.id, vec![], vec![]).await;
    Ok(Json(ActionResult { undo_token: None, message: "Label updated".into() }))
}

pub async fn delete_label(
    State(s): State<AppState>,
    user: CurrentUser,
    Path((inbox_ref, label)): Path<(String, String)>,
) -> ApiResult<Json<ActionResult>> {
    let (inbox, _) = access::require(&s.db, &user, &inbox_ref, Role::User).await?;
    let boxes = access::boxes(&s.db, inbox.id).await?;
    if boxes.is_system(&label) {
        return Err(AppError::BadRequest("Not a label".into()));
    }
    // Messages only carrying this label move to the archive first.
    let rows: Vec<(String, Vec<String>)> =
        sqlx::query_as("SELECT email_id, mailbox_ids FROM mail_index WHERE inbox_id = $1 AND $2 = ANY(mailbox_ids)")
            .bind(inbox.id)
            .bind(&label)
            .fetch_all(&s.db)
            .await?;
    let mut upd = Map::new();
    for (id, mb) in rows {
        let mut next: BTreeSet<String> = mb.into_iter().filter(|m| *m != label).collect();
        if next.is_empty() {
            next.insert(boxes.archive.clone());
        }
        upd.insert(id, json!({"mailboxIds": map_of(&next)}));
    }
    email_set(&s, &inbox, upd).await?;
    let r = s
        .st
        .jmap(vec![json!(["Mailbox/set", {"accountId": inbox.account()?, "destroy": [label], "onDestroyRemoveEmails": false}, "0"])])
        .await?;
    r.set_ok("0")?;
    sqlx::query("DELETE FROM label_colors WHERE inbox_id = $1 AND label_id = $2")
        .bind(inbox.id)
        .bind(&label)
        .execute(&s.db)
        .await?;
    crate::mailindex::sync_inbox(&s, &inbox).await?;
    audit(&s.db, Some(user.id), Some(inbox.id), "label.deleted", None, Some(&label), "web").await?;
    Ok(Json(ActionResult { undo_token: None, message: "Label deleted".into() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b() -> Boxes {
        Boxes { inbox: "i".into(), archive: "a".into(), sent: "s".into(), drafts: "d".into(), trash: "t".into(), junk: "j".into() }
    }

    #[test]
    fn archive_keeps_labels_or_falls_back_to_archive() {
        let bx = b();
        assert_eq!(new_mailboxes(&ThreadAction::Archive, &bx, &["i".into()], false), Some(BTreeSet::from(["a".into()])));
        assert_eq!(new_mailboxes(&ThreadAction::Archive, &bx, &["i".into(), "L".into()], false), Some(BTreeSet::from(["L".into()])));
        assert_eq!(new_mailboxes(&ThreadAction::Archive, &bx, &["s".into()], true), None);
    }

    #[test]
    fn move_to_inbox_and_labels() {
        let bx = b();
        assert_eq!(new_mailboxes(&ThreadAction::MoveToInbox, &bx, &["a".into()], false), Some(BTreeSet::from(["i".into()])));
        assert_eq!(
            new_mailboxes(&ThreadAction::AddLabel { label_id: "L".into() }, &bx, &["a".into()], false),
            Some(BTreeSet::from(["L".into()]))
        );
        assert_eq!(new_mailboxes(&ThreadAction::Untrash, &bx, &["t".into()], true), Some(BTreeSet::from(["s".into()])));
    }
}

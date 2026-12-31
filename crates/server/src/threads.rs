//! Screen-ready reads: /me, thread lists, a thread, search, attachments.

use crate::access::{self, InboxRow};
use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError};
use crate::html;
use crate::readstate::{self, unread_sql};
use crate::AppState;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use poposta_api_types::*;
use poposta_core::{display, recipients, search as gsearch};
use poposta_stalwart::{list as jlist, s as sv};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use uuid::Uuid;

const PAGE: i64 = 100;

fn ms(t: DateTime<Utc>) -> Millis {
    t.timestamp_millis()
}

/// One message as the badge sees it: sent by us, kind, closing note.
type BadgeMsg<'a> = (bool, Option<&'a str>, bool);

/// The list badge, from the messages oldest first. Mirrors the Waiting for
/// reply rule (`stats::WAITING_COND`): the newest message that is ours or a
/// person's decides; machines' mail doesn't count.
pub fn badge(msgs: &[BadgeMsg], in_inbox: bool) -> Option<ThreadBadge> {
    let last_person = msgs.iter().rev().find(|m| m.0 || m.1 == Some("human"));
    if let Some((false, _, false)) = last_person {
        if in_inbox {
            return Some(ThreadBadge::NeedsReply);
        }
    }
    let last = msgs.last()?;
    if !last.0 {
        match last.1 {
            Some("auto") => return Some(ThreadBadge::Automatic),
            Some("bounce") => return Some(ThreadBadge::Bounce),
            Some("report") => return Some(ThreadBadge::Report),
            _ => {}
        }
    }
    matches!(last_person, Some((false, _, true))).then_some(ThreadBadge::NoReplyNeeded)
}

/// For a conversation in Trash or Spam: (deleted automatically at, kept by
/// the retention rule until — if that is still ahead). Messages are
/// (received, trashed, in Trash or Spam).
fn trash_dates(msgs: &[(DateTime<Utc>, Option<DateTime<Utc>>, bool)], days: i32) -> (Option<Millis>, Option<Millis>) {
    let hidden: Vec<_> = msgs.iter().filter(|m| m.2).collect();
    let deletes = hidden.iter().map(|m| crate::retention::deletes_at(m.0, m.1, days)).max();
    let kept = hidden.iter().map(|m| crate::retention::kept_until(m.0, days)).max().filter(|k| *k > Utc::now());
    (deletes.map(ms), kept.map(ms))
}

// ---------------------------------------------------------------------------
// /me
// ---------------------------------------------------------------------------

pub async fn labels_for(db: &sqlx::PgPool, user: Uuid, inbox: Uuid) -> ApiResult<Vec<LabelInfo>> {
    let rows: Vec<(String, String, Option<i32>)> = sqlx::query_as(
        "SELECT mb.mailbox_id, mb.name, lc.color FROM mailboxes mb
         LEFT JOIN label_colors lc ON lc.inbox_id = mb.inbox_id AND lc.label_id = mb.mailbox_id
         WHERE mb.inbox_id = $1 AND mb.role IS NULL ORDER BY lower(mb.name)",
    )
    .bind(inbox)
    .fetch_all(db)
    .await?;
    // A conversation is open while any of its messages is in the Inbox
    // (archiving is "done"); the label may sit on any of its messages.
    let counts: Vec<(String, i64, i64, i64, i64)> = sqlx::query_as(&format!(
        "WITH th AS (
            SELECT thread_id, bool_or(in_inbox) AS open FROM mail_index
            WHERE inbox_id = $2 AND NOT is_draft GROUP BY thread_id)
         SELECT l, count(DISTINCT m.thread_id), count(DISTINCT m.thread_id) FILTER (WHERE {unread}),
                count(DISTINCT m.thread_id) FILTER (WHERE th.open),
                count(DISTINCT m.thread_id) FILTER (WHERE th.open AND {unread})
         FROM mail_index m JOIN th ON th.thread_id = m.thread_id, unnest(m.labels) l
         WHERE m.inbox_id = $2 AND NOT m.in_trash AND NOT m.in_spam AND NOT m.is_draft GROUP BY l",
        unread = unread_sql("$1")
    ))
    .bind(user)
    .bind(inbox)
    .fetch_all(db)
    .await?;
    let counts: HashMap<String, (i64, i64, i64, i64)> =
        counts.into_iter().map(|(l, total, unread, open, open_unread)| (l, (total, unread, open, open_unread))).collect();
    Ok(rows
        .into_iter()
        .enumerate()
        .map(|(i, (id, name, color))| LabelInfo {
            unread: counts.get(&id).map(|c| c.1).unwrap_or(0),
            total: counts.get(&id).map(|c| c.0).unwrap_or(0),
            open: counts.get(&id).map(|c| c.2).unwrap_or(0),
            open_unread: counts.get(&id).map(|c| c.3).unwrap_or(0),
            id,
            name,
            color: color.unwrap_or(i as i32 % 4),
        })
        .collect())
}

async fn folder_counts(db: &sqlx::PgPool, user: Uuid, inbox: Uuid) -> ApiResult<FolderCounts> {
    let unread_threads = |cond: &str| {
        format!(
            "SELECT count(*) FROM (SELECT 1 FROM mail_index m WHERE m.inbox_id = $2 AND NOT m.is_draft
             GROUP BY m.thread_id HAVING bool_or({cond}) AND bool_or({})) x",
            unread_sql("$1")
        )
    };
    let (inbox_unread,): (i64,) = sqlx::query_as(&unread_threads("m.in_inbox")).bind(user).bind(inbox).fetch_one(db).await?;
    let (spam_unread,): (i64,) = sqlx::query_as(&unread_threads("m.in_spam")).bind(user).bind(inbox).fetch_one(db).await?;
    let (assigned_to_me,): (i64,) =
        // Still in the Inbox: archiving a conversation means it is done.
        sqlx::query_as(
            "SELECT count(*) FROM assignments a WHERE a.assignee_id = $1 AND a.inbox_id = $2 AND EXISTS
             (SELECT 1 FROM mail_index m WHERE m.inbox_id = a.inbox_id AND m.thread_id = a.thread_id AND m.in_inbox)",
        )
            .bind(user)
            .bind(inbox)
            .fetch_one(db)
            .await?;
    let (drafts,): (i64,) = sqlx::query_as("SELECT count(*) FROM drafts WHERE inbox_id = $1")
        .bind(inbox)
        .fetch_one(db)
        .await?;
    let waiting = crate::stats::waiting_count(db, inbox).await?;
    Ok(FolderCounts { inbox_unread, assigned_to_me, drafts, spam_unread, waiting })
}

pub async fn me(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<Me>> {
    let mut inboxes = Vec::new();
    for (inbox, role) in access::my_inboxes(&s.db, user.id).await? {
        inboxes.push(InboxInfo {
            id: inbox.id.to_string(),
            slug: inbox.slug.clone(),
            address: inbox.address.clone(),
            aliases: access::alias_infos(&s.db, inbox.id).await?,
            display_name: inbox.display_name.clone(),
            mark: inbox.mark(),
            icon: inbox.icon.clone(),
            role,
            counts: folder_counts(&s.db, user.id, inbox.id).await?,
            labels: labels_for(&s.db, user.id, inbox.id).await?,
        });
    }
    let (start_path,): (Option<String>,) = sqlx::query_as("SELECT start_path FROM users WHERE id = $1").bind(user.id).fetch_one(&s.db).await?;
    Ok(Json(Me { user: access::person(user.id, &user.name, &user.email), is_admin: user.is_admin, inboxes, start_path }))
}

/// Personal preferences kept on the server (they follow the user to every device).
pub async fn put_preferences(State(s): State<AppState>, user: CurrentUser, Json(p): Json<PreferencesUpdate>) -> ApiResult<Json<ActionResult>> {
    let path = p.start_path.filter(|p| !p.is_empty());
    if let Some(p) = &path {
        if !p.starts_with("/i/") || p.len() > 300 {
            return Err(AppError::BadRequest("Invalid start page".into()));
        }
    }
    sqlx::query("UPDATE users SET start_path = $2 WHERE id = $1").bind(user.id).bind(&path).execute(&s.db).await?;
    Ok(Json(ActionResult { undo_token: None, message: "Start page saved".into() }))
}

// ---------------------------------------------------------------------------
// Thread lists
// ---------------------------------------------------------------------------

#[derive(Default)]
struct ListFilter {
    folder: Option<Folder>,
    label: Option<String>,
    only: Option<(Vec<Uuid>, Vec<String>)>,
    unread: Option<bool>,
    starred: Option<bool>,
    include_hidden: bool,
    offset: i64,
    /// Rows per page, if not the usual number.
    limit: Option<i64>,
}

async fn summaries(s: &AppState, user: &CurrentUser, inboxes: &[InboxRow], f: ListFilter) -> ApiResult<ThreadPage> {
    if f.folder == Some(Folder::Drafts) {
        return draft_summaries(s, inboxes, None).await;
    }
    let ids: Vec<Uuid> = inboxes.iter().map(|i| i.id).collect();
    let cond = match (f.folder, &f.label) {
        (_, Some(_)) => "t.has_label AND NOT t.all_hidden",
        (Some(Folder::Inbox), _) => "t.in_inbox",
        (Some(Folder::Starred), _) => "t.starred AND NOT t.all_hidden",
        // Archived is done, as in the folder's count and the Overview.
        (Some(Folder::Assigned), _) => {
            "t.in_inbox AND EXISTS (SELECT 1 FROM assignments a WHERE a.inbox_id = t.inbox_id AND a.thread_id = t.thread_id AND a.assignee_id = $1)"
        }
        (Some(Folder::Waiting), _) => crate::stats::WAITING_COND,
        (Some(Folder::Sent), _) => "t.any_sent AND NOT t.all_hidden",
        (Some(Folder::Spam), _) => "t.in_spam",
        (Some(Folder::Trash), _) => "t.in_trash",
        (Some(Folder::All), _) | (Some(Folder::Drafts), _) => "NOT t.all_hidden",
        (None, None) if f.include_hidden => "true",
        (None, None) => "NOT t.all_hidden",
    };
    let only = if f.only.is_some() {
        "AND (m.inbox_id, m.thread_id) IN (SELECT * FROM unnest($7::uuid[], $8::text[]))"
    } else {
        ""
    };
    let sql = format!(
        "WITH t AS (
            SELECT m.inbox_id, m.thread_id, max(m.received_at) AS latest_at,
              bool_or(m.in_inbox) AS in_inbox, bool_or(m.in_trash) AS in_trash, bool_or(m.in_spam) AS in_spam,
              bool_and(m.in_trash OR m.in_spam) AS all_hidden, bool_or(m.is_sent) AS any_sent,
              bool_or('$flagged' = ANY(m.keywords)) AS starred, bool_or({unread}) AS unread,
              bool_or($4::text IS NOT NULL AND $4 = ANY(m.labels)) AS has_label
            FROM mail_index m WHERE m.inbox_id = ANY($2) AND NOT m.is_draft {only}
            GROUP BY m.inbox_id, m.thread_id)
         SELECT t.inbox_id, t.thread_id, t.latest_at, t.in_inbox, t.starred, t.unread, count(*) OVER () AS total
         FROM t WHERE {cond} AND ($3::bool IS NULL OR t.unread = $3) AND ($9::bool IS NULL OR t.starred = $9)
         ORDER BY t.latest_at DESC OFFSET $5 LIMIT $6",
        unread = unread_sql("$1"),
    );
    let limit = f.limit.unwrap_or(PAGE);
    let (only_inboxes, only_threads) = f.only.clone().unwrap_or_default();
    let rows: Vec<(Uuid, String, DateTime<Utc>, bool, bool, bool, i64)> = sqlx::query_as(&sql)
        .bind(user.id)
        .bind(&ids)
        .bind(f.unread)
        .bind(&f.label)
        .bind(f.offset)
        .bind(limit)
        .bind(&only_inboxes)
        .bind(&only_threads)
        .bind(f.starred)
        .fetch_all(&s.db)
        .await?;
    let total = rows.first().map(|r| r.6).unwrap_or(0);
    let next_cursor = (f.offset + (rows.len() as i64) < total).then(|| (f.offset + limit).to_string());

    // Second pass: the messages of just this page's threads.
    let page_inboxes: Vec<Uuid> = rows.iter().map(|r| r.0).collect();
    let page_threads: Vec<String> = rows.iter().map(|r| r.1.clone()).collect();
    type Row = (
        Uuid,
        String,
        Option<String>,
        String,
        sqlx::types::Json<Vec<Address>>,
        String,
        String,
        bool,
        bool,
        Vec<String>,
        Option<String>,
        Option<String>,
        bool,
        DateTime<Utc>,
        Option<DateTime<Utc>>,
        bool,
    );
    let msgs: Vec<Row> = sqlx::query_as(
        "SELECT inbox_id, thread_id, from_name, from_email, to_json, subject, preview, has_attachment, is_sent, labels, auth,
                kind, closing, received_at, trashed_at, in_trash OR in_spam
         FROM mail_index WHERE NOT is_draft AND (inbox_id, thread_id) IN (SELECT * FROM unnest($1::uuid[], $2::text[]))
         ORDER BY received_at ASC",
    )
    .bind(&page_inboxes)
    .bind(&page_threads)
    .fetch_all(&s.db)
    .await?;
    let mut by_thread: HashMap<(Uuid, String), Vec<&Row>> = HashMap::new();
    for m in &msgs {
        by_thread.entry((m.0, m.1.clone())).or_default().push(m);
    }
    let assignees = assignees(s, &page_inboxes, &page_threads).await?;
    let hidden_view = matches!(f.folder, Some(Folder::Trash | Folder::Spam));
    let retention = if hidden_view { crate::retention::days_by_inbox(&s.db, &ids).await? } else { HashMap::new() };
    let slugs: HashMap<Uuid, (&str, &str)> = inboxes.iter().map(|i| (i.id, (i.slug.as_str(), i.display_name.as_str()))).collect();

    let mut threads = Vec::new();
    for (inbox_id, thread_id, latest_at, in_inbox, starred, unread, _) in rows {
        let Some(ms_) = by_thread.get(&(inbox_id, thread_id.clone())) else { continue };
        let (slug, inbox_name) = slugs.get(&inbox_id).copied().unwrap_or(("", ""));
        let mut senders: Vec<String> = Vec::new();
        let mut labels: Vec<String> = Vec::new();
        let mut has_attachment = false;
        let mut any_sent = false;
        for m in ms_ {
            // Correspondents first, the inbox itself ("me") last.
            if m.8 {
                any_sent = true;
            } else {
                let name = m.2.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| m.3.clone());
                senders.retain(|x| x != &name);
                senders.push(name);
            }
            for l in &m.9 {
                if !labels.contains(l) {
                    labels.push(l.clone());
                }
            }
            has_attachment |= m.7;
        }
        if any_sent {
            senders.push(inbox_name.to_string());
        }
        let first = ms_[0];
        let last = ms_[ms_.len() - 1];
        let lead = ms_.iter().rev().find(|m| !m.8).copied().unwrap_or(first);
        let lead_name = lead.2.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| lead.3.clone());
        let sent_to = ms_.iter().rev().find(|m| m.8).and_then(|m| m.4 .0.first().map(|a| a.email.clone()));
        let sender_avatar = if lead.8 { None } else { crate::sender_avatars::resolve(&lead.3, lead.10.as_deref()).0 };
        let badge_msgs: Vec<BadgeMsg> = ms_.iter().map(|m| (m.8, m.11.as_deref(), m.12)).collect();
        let (deletes_at, retained_until) = if hidden_view {
            let dates: Vec<_> = ms_.iter().map(|m| (m.13, m.14, m.15)).collect();
            trash_dates(&dates, retention.get(&inbox_id).copied().unwrap_or(180))
        } else {
            (None, None)
        };
        threads.push(ThreadSummary {
            inbox_id: inbox_id.to_string(),
            inbox_slug: slug.to_string(),
            subject: if first.5.is_empty() { "(no subject)".into() } else { first.5.clone() },
            snippet: last.6.clone(),
            sender_initials: if lead.8 { display::initials(inbox_name) } else { display::initials(&lead_name) },
            sender_color: display::avatar_color(&lead.3).to_string(),
            senders,
            message_count: ms_.len() as i64,
            latest_at: ms(latest_at),
            labels,
            has_attachment,
            unread,
            starred,
            in_inbox,
            assignee: assignees.get(&(inbox_id, thread_id.clone())).cloned(),
            active: s.hub.active(inbox_id, &thread_id, Some(user.id)),
            sent_to: if f.folder == Some(Folder::Sent) { sent_to } else { None },
            sender_avatar,
            badge: badge(&badge_msgs, in_inbox),
            deletes_at,
            retained_until,
            thread_id,
        });
    }
    Ok(ThreadPage { threads, next_cursor, total })
}

async fn assignees(s: &AppState, inboxes: &[Uuid], threads: &[String]) -> ApiResult<HashMap<(Uuid, String), Person>> {
    let rows: Vec<(Uuid, String, Uuid, String, String)> = sqlx::query_as(
        "SELECT a.inbox_id, a.thread_id, u.id, u.name, u.email FROM assignments a JOIN users u ON u.id = a.assignee_id
         WHERE (a.inbox_id, a.thread_id) IN (SELECT * FROM unnest($1::uuid[], $2::text[]))",
    )
    .bind(inboxes)
    .bind(threads)
    .fetch_all(&s.db)
    .await?;
    Ok(rows.into_iter().map(|(i, t, u, n, e)| ((i, t), access::person(u, &n, &e))).collect())
}

/// Rows for exactly these conversations (for the Overview).
pub(crate) async fn summaries_of(s: &AppState, user: &CurrentUser, inboxes: &[InboxRow], threads: &[(Uuid, String)]) -> ApiResult<Vec<ThreadSummary>> {
    if threads.is_empty() {
        return Ok(vec![]);
    }
    let f = ListFilter {
        only: Some(threads.iter().cloned().unzip()),
        include_hidden: true,
        limit: Some(threads.len() as i64),
        ..Default::default()
    };
    Ok(summaries(s, user, inboxes, f).await?.threads)
}

/// Shared drafts as list rows: the newest 200, or all the ones named.
pub(crate) async fn draft_summaries(s: &AppState, inboxes: &[InboxRow], only: Option<&[Uuid]>) -> ApiResult<ThreadPage> {
    let ids: Vec<Uuid> = inboxes.iter().map(|i| i.id).collect();
    let rows: Vec<(Uuid, Uuid, String, String, String, DateTime<Utc>, String, String)> = sqlx::query_as(
        "SELECT d.id, d.inbox_id, d.subject, d.body, d.to_field, d.updated_at, u.name, u.email
         FROM drafts d JOIN users u ON u.id = d.editor_id WHERE d.inbox_id = ANY($1)
           AND ($2::uuid[] IS NULL OR d.id = ANY($2)) ORDER BY d.updated_at DESC
           LIMIT CASE WHEN $2::uuid[] IS NULL THEN 200 END",
    )
    .bind(&ids)
    .bind(only)
    .fetch_all(&s.db)
    .await?;
    let slugs: HashMap<Uuid, &str> = inboxes.iter().map(|i| (i.id, i.slug.as_str())).collect();
    let threads: Vec<ThreadSummary> = rows
        .into_iter()
        .map(|(id, inbox, subject, body, to, at, name, email)| ThreadSummary {
            inbox_id: inbox.to_string(),
            inbox_slug: slugs.get(&inbox).copied().unwrap_or("").to_string(),
            thread_id: format!("draft:{id}"),
            subject: if subject.is_empty() { "(no subject)".into() } else { subject },
            // The draft body is rich text: show it as plain words.
            snippet: display::html_to_text(&body).split_whitespace().collect::<Vec<_>>().join(" ").chars().take(160).collect(),
            senders: vec![format!("Draft · {name}")],
            sender_initials: display::initials(&name),
            sender_color: display::avatar_color(&email).to_string(),
            message_count: 1,
            latest_at: ms(at),
            labels: vec![],
            has_attachment: false,
            unread: false,
            starred: false,
            in_inbox: false,
            assignee: None,
            active: vec![],
            sent_to: (!to.is_empty()).then_some(to),
            sender_avatar: None,
            badge: None,
            deletes_at: None,
            retained_until: None,
        })
        .collect();
    let total = threads.len() as i64;
    Ok(ThreadPage { threads, next_cursor: None, total })
}

/// "all" or an inbox slug/id -> the inboxes to read from, permission-checked.
async fn scope(s: &AppState, user: &CurrentUser, inbox: &str) -> ApiResult<Vec<InboxRow>> {
    if inbox == "all" || inbox.is_empty() {
        Ok(access::my_inboxes(&s.db, user.id).await?.into_iter().map(|(i, _)| i).collect())
    } else {
        Ok(vec![access::require(&s.db, user, inbox, Role::Viewer).await?.0])
    }
}

#[derive(Deserialize)]
pub struct ListQuery {
    inbox: String,
    folder: Option<String>,
    label: Option<String>,
    cursor: Option<String>,
    unread: Option<bool>,
}

pub async fn list(State(s): State<AppState>, user: CurrentUser, Query(q): Query<ListQuery>) -> ApiResult<Json<ThreadPage>> {
    let inboxes = scope(&s, &user, &q.inbox).await?;
    let mut f = ListFilter {
        offset: q.cursor.as_deref().and_then(|c| c.parse().ok()).unwrap_or(0),
        unread: q.unread,
        ..Default::default()
    };
    if let Some(label) = q.label.filter(|l| !l.is_empty()) {
        if inboxes.len() != 1 {
            return Err(AppError::BadRequest("Labels belong to one inbox".into()));
        }
        // Accept a label id or a (case-insensitive) name.
        let id: Option<(String,)> = sqlx::query_as(
            "SELECT mailbox_id FROM mailboxes WHERE inbox_id = $1 AND role IS NULL AND (mailbox_id = $2 OR lower(name) = lower($2))",
        )
        .bind(inboxes[0].id)
        .bind(&label)
        .fetch_optional(&s.db)
        .await?;
        f.label = Some(id.ok_or_else(|| AppError::NotFound("Label not found".into()))?.0);
    } else {
        f.folder = Some(q.folder.as_deref().and_then(Folder::parse).unwrap_or(Folder::Inbox));
    }
    Ok(Json(summaries(&s, &user, &inboxes, f).await?))
}

// ---------------------------------------------------------------------------
// Search: Gmail operators -> JMAP Email/query; is:unread uses our read tables.
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct SearchQueryParams {
    q: String,
    inbox: Option<String>,
    cursor: Option<String>,
}

fn day(d: &str) -> String {
    format!("{d}T00:00:00Z")
}

pub async fn search(State(s): State<AppState>, user: CurrentUser, Query(p): Query<SearchQueryParams>) -> ApiResult<Json<ThreadPage>> {
    let inboxes = scope(&s, &user, p.inbox.as_deref().unwrap_or("all")).await?;
    let q = gsearch::parse(&p.q);
    let mut f = ListFilter {
        offset: p.cursor.as_deref().and_then(|c| c.parse().ok()).unwrap_or(0),
        unread: q.unread,
        starred: q.starred,
        include_hidden: true,
        ..Default::default()
    };
    let mut only_inboxes = Vec::new();
    let mut only_threads = Vec::new();
    for inbox in &inboxes {
        let Ok(account) = inbox.account() else { continue };
        let Ok(boxes) = access::boxes(&s.db, inbox.id).await else { continue };
        let mut conds: Vec<Value> = Vec::new();
        for t in &q.text {
            conds.push(json!({"text": t}));
        }
        for t in &q.not_text {
            conds.push(json!({"operator": "NOT", "conditions": [{"text": t}]}));
        }
        for t in &q.from {
            conds.push(json!({"from": t}));
        }
        for t in &q.to {
            conds.push(json!({"to": t}));
        }
        for t in &q.subject {
            conds.push(json!({"subject": t}));
        }
        if q.has_attachment {
            conds.push(json!({"hasAttachment": true}));
        }
        if let Some(b) = &q.before {
            conds.push(json!({"before": day(b)}));
        }
        if let Some(a) = &q.after {
            conds.push(json!({"after": day(a)}));
        }
        let mut skip = false;
        for l in &q.labels {
            let id: Option<(String,)> = sqlx::query_as(
                "SELECT mailbox_id FROM mailboxes WHERE inbox_id = $1 AND role IS NULL AND lower(name) = lower($2)",
            )
            .bind(inbox.id)
            .bind(l)
            .fetch_optional(&s.db)
            .await?;
            match id {
                Some((id,)) => conds.push(json!({"inMailbox": id})),
                None => skip = true,
            }
        }
        if skip {
            continue;
        }
        match q.location {
            Some(gsearch::Location::Inbox) => conds.push(json!({"inMailbox": boxes.inbox})),
            Some(gsearch::Location::Sent) => conds.push(json!({"inMailbox": boxes.sent})),
            Some(gsearch::Location::Drafts) => conds.push(json!({"inMailbox": boxes.drafts})),
            Some(gsearch::Location::Spam) => conds.push(json!({"inMailbox": boxes.junk})),
            Some(gsearch::Location::Trash) => conds.push(json!({"inMailbox": boxes.trash})),
            Some(gsearch::Location::Anywhere) => {}
            None => conds.push(json!({"inMailboxOtherThan": [boxes.trash, boxes.junk, boxes.drafts]})),
        }
        let filter = json!({"operator": "AND", "conditions": conds});
        let r = s
            .st
            .jmap(vec![json!(["Email/query", {"accountId": account, "filter": filter, "sort": [{"property": "receivedAt", "isAscending": false}], "limit": 500}, "0"])])
            .await?;
        let ids: Vec<String> = r.get("0")?["ids"].as_array().map(|a| a.iter().map(s_).collect()).unwrap_or_default();
        if ids.is_empty() {
            continue;
        }
        let threads: Vec<(String,)> =
            sqlx::query_as("SELECT DISTINCT thread_id FROM mail_index WHERE inbox_id = $1 AND email_id = ANY($2)")
                .bind(inbox.id)
                .bind(&ids)
                .fetch_all(&s.db)
                .await?;
        for (t,) in threads {
            only_inboxes.push(inbox.id);
            only_threads.push(t);
        }
    }
    f.only = Some((only_inboxes, only_threads));
    Ok(Json(summaries(&s, &user, &inboxes, f).await?))
}

fn s_(v: &Value) -> String {
    sv(v)
}

// ---------------------------------------------------------------------------
// One thread
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct DetailQuery {
    read: Option<bool>,
    images: Option<bool>,
}

fn addrs(v: &Value) -> Vec<Address> {
    v.as_array()
        .map(|a| {
            a.iter()
                .map(|x| Address {
                    name: x["name"].as_str().map(str::to_string).filter(|n| !n.is_empty()),
                    email: x["email"].as_str().unwrap_or("").to_string(),
                })
                .collect()
        })
        .unwrap_or_default()
}

pub async fn detail(
    State(s): State<AppState>,
    user: CurrentUser,
    Path((inbox_ref, thread_id)): Path<(String, String)>,
    Query(q): Query<DetailQuery>,
) -> ApiResult<Json<ThreadDetail>> {
    let (inbox, role) = access::require(&s.db, &user, &inbox_ref, Role::Viewer).await?;
    let account = inbox.account()?.to_string();
    let boxes = access::boxes(&s.db, inbox.id).await?;

    if q.read.unwrap_or(false) {
        let n = readstate::mark_threads_read(&s.db, user.id, inbox.id, std::slice::from_ref(&thread_id)).await?;
        if n > 0 {
            s.hub.read_changed(user.id, inbox.id, vec![thread_id.clone()]).await;
        }
    }

    let rows: Vec<(String, bool, bool, Option<String>)> = sqlx::query_as(&format!(
        "SELECT m.email_id, {} AS unread, m.is_sent, m.auth FROM mail_index m
         WHERE m.inbox_id = $2 AND m.thread_id = $3 AND NOT m.is_draft ORDER BY m.received_at ASC",
        unread_sql("$1")
    ))
    .bind(user.id)
    .bind(inbox.id)
    .bind(&thread_id)
    .fetch_all(&s.db)
    .await?;
    if rows.is_empty() {
        return Err(AppError::NotFound("Conversation not found".into()));
    }
    let ids: Vec<String> = rows.iter().map(|r| r.0.clone()).collect();
    let r = s
        .st
        .jmap(vec![json!(["Email/get", {
            "accountId": account, "ids": ids,
            "properties": ["id", "threadId", "from", "to", "cc", "replyTo", "subject", "receivedAt", "preview", "htmlBody",
                           "textBody", "attachments", "bodyValues", "mailboxIds", "keywords", "messageId"],
            "fetchHTMLBodyValues": true, "fetchTextBodyValues": true, "maxBodyValueBytes": 2_000_000
        }, "0"])])
        .await?;
    let mut emails: HashMap<String, Value> = jlist(r.get("0")?).into_iter().map(|e| (sv(&e["id"]), e)).collect();

    let sent_by: HashMap<String, Person> = {
        let rows: Vec<(String, Uuid, String, String)> = sqlx::query_as(
            "SELECT a.email_id, u.id, u.name, u.email FROM audit_log a JOIN users u ON u.id = a.principal_id
             WHERE a.inbox_id = $1 AND a.thread_id = $2 AND a.action = 'message.sent' AND a.email_id IS NOT NULL",
        )
        .bind(inbox.id)
        .bind(&thread_id)
        .fetch_all(&s.db)
        .await?;
        rows.into_iter().map(|(e, u, n, m)| (e, access::person(u, &n, &m))).collect()
    };

    let show_images = q.images.unwrap_or(false);
    let mut messages = Vec::new();
    let mut labels: Vec<String> = Vec::new();
    let (mut in_inbox, mut in_trash, mut in_spam, mut starred) = (false, false, false, false);
    for (id, unread, is_sent, auth) in &rows {
        let Some(e) = emails.remove(id) else { continue };
        let mb: Vec<String> = e["mailboxIds"].as_object().map(|m| m.keys().cloned().collect()).unwrap_or_default();
        in_inbox |= mb.contains(&boxes.inbox);
        in_trash |= mb.contains(&boxes.trash);
        in_spam |= !boxes.junk.is_empty() && mb.contains(&boxes.junk);
        starred |= e["keywords"].get("$flagged").is_some();
        for m in mb.iter().filter(|m| !boxes.is_system(m)) {
            if !labels.contains(m) {
                labels.push(m.clone());
            }
        }
        let mut m = build_message(&inbox, &account, &e, *unread, *is_sent, show_images, sent_by.get(id).cloned());
        if !*is_sent {
            let (avatar, brand) = crate::sender_avatars::resolve(&m.from.email, auth.as_deref());
            m.sender_avatar = avatar;
            m.sender_brand = brand;
            m.sender_auth = auth.as_deref().map(|a| if a.starts_with("pass") { "pass".to_string() } else { a.to_string() }).filter(|a| a != "none");
            m.sender_domain = m.from.email.rsplit_once('@').map(|(_, d)| d.to_lowercase()).unwrap_or_default();
        }
        messages.push(m);
    }
    let subject = messages.first().map(|m| m.subject.clone()).unwrap_or_default();

    // Reply defaults for every message; the thread-level ones are the latest's.
    let own = access::own_addresses(&s.db, &inbox).await?;
    let ownref = recipients::OwnAddresses { addresses: &own };
    for m in messages.iter_mut() {
        let input = recipients::ReplyInput { from: &m.from, reply_to: &m.reply_to, to: &m.to, cc: &m.cc, is_own_message: m.is_sent };
        let from_address = ownref
            .matching(m.to.iter().chain(m.cc.iter()).chain(std::iter::once(&m.from)))
            .unwrap_or_else(|| inbox.address.clone());
        let all = recipients::reply_all(&input, &ownref);
        let one = recipients::reply_sender(&input, &ownref);
        let subj = display::reply_subject(&m.subject);
        m.reply_all = ReplyDefaults { from_address: from_address.clone(), to: all.to, cc: all.cc, subject: subj.clone(), in_reply_to: Some(m.id.clone()) };
        m.reply_sender = ReplyDefaults { from_address, to: one.to, cc: one.cc, subject: subj, in_reply_to: Some(m.id.clone()) };
    }
    let (reply_all, reply_sender) = messages.last().map(|m| (m.reply_all.clone(), m.reply_sender.clone())).unwrap_or_default();

    // "Seen by": other members for whom the latest inbound message is read.
    // Badge, Trash dates and the newest outside sender.
    type Meta = (bool, Option<String>, bool, DateTime<Utc>, Option<DateTime<Utc>>, bool, String);
    let meta: Vec<Meta> = sqlx::query_as(
        "SELECT is_sent, kind, closing, received_at, trashed_at, in_trash OR in_spam, from_email FROM mail_index
         WHERE inbox_id = $1 AND thread_id = $2 AND NOT is_draft ORDER BY received_at ASC",
    )
    .bind(inbox.id)
    .bind(&thread_id)
    .fetch_all(&s.db)
    .await?;
    let badge_msgs: Vec<BadgeMsg> = meta.iter().map(|m| (m.0, m.1.as_deref(), m.2)).collect();
    let badge = badge(&badge_msgs, in_inbox);
    let (deletes_at, retained_until) = if in_trash || in_spam {
        let days = crate::retention::days_for(&s.db, inbox.id).await?;
        trash_dates(&meta.iter().map(|m| (m.3, m.4, m.5)).collect::<Vec<_>>(), days)
    } else {
        (None, None)
    };
    let last_sender = meta.iter().rev().find(|m| !m.0).map(|m| m.6.clone()).filter(|e| !e.is_empty());

    let latest_inbound = rows.iter().rev().find(|r| !r.2).map(|r| r.0.clone());
    let seen_by = match latest_inbound {
        Some(eid) => {
            let rows: Vec<(Uuid, String, String)> = sqlx::query_as(&format!(
                "SELECT u.id, u.name, u.email FROM memberships ms JOIN users u ON u.id = ms.principal_id
                 JOIN mail_index m ON m.inbox_id = ms.inbox_id AND m.email_id = $2
                 WHERE ms.inbox_id = $1 AND u.id <> $3 AND NOT {}",
                unread_sql("u.id")
            ))
            .bind(inbox.id)
            .bind(&eid)
            .bind(user.id)
            .fetch_all(&s.db)
            .await?;
            rows.into_iter().map(|(i, n, e)| access::person(i, &n, &e)).collect()
        }
        None => vec![],
    };

    let assignee: Option<(Uuid, String, String)> = sqlx::query_as(
        "SELECT u.id, u.name, u.email FROM assignments a JOIN users u ON u.id = a.assignee_id WHERE a.inbox_id = $1 AND a.thread_id = $2",
    )
    .bind(inbox.id)
    .bind(&thread_id)
    .fetch_optional(&s.db)
    .await?;

    let drafts = crate::send::drafts_for_thread(&s.db, inbox.id, &thread_id).await?;
    let unread = messages.iter().any(|m| m.unread);
    let _ = role;
    Ok(Json(ThreadDetail {
        inbox_id: inbox.id.to_string(),
        inbox_slug: inbox.slug.clone(),
        thread_id: thread_id.clone(),
        subject,
        labels,
        messages,
        in_inbox,
        in_trash,
        in_spam,
        starred,
        unread,
        assignee: assignee.map(|(i, n, e)| access::person(i, &n, &e)),
        seen_by,
        drafts,
        active: s.hub.active(inbox.id, &thread_id, Some(user.id)),
        reply_all,
        reply_sender,
        badge,
        deletes_at,
        retained_until,
        last_sender,
    }))
}

fn body_of(e: &Value, key: &str) -> Option<(String, String)> {
    let parts = e[key].as_array()?;
    let mut out = String::new();
    let mut kind = String::new();
    for p in parts {
        let pid = p["partId"].as_str()?;
        if let Some(v) = e["bodyValues"][pid]["value"].as_str() {
            out.push_str(v);
            kind = p["type"].as_str().unwrap_or("").to_string();
        }
    }
    (!out.is_empty()).then_some((out, kind))
}

/// The signature covers everything the response depends on: mailbox,
/// blob, file name and type.
fn attachment_sig_data(inbox_slug: &str, blob: &str, name: &str, mime: &str) -> String {
    format!("att|{inbox_slug}|{blob}|{name}|{mime}")
}

pub fn attachment_url(inbox_slug: &str, blob: &str, name: &str, mime: &str) -> String {
    let name = if name.is_empty() { "file" } else { name };
    format!(
        "/api/v1/attachments/{inbox_slug}/{blob}/{}?type={}&{}",
        poposta_stalwart::urlencode(name),
        poposta_stalwart::urlencode(mime),
        access::signed_query(&attachment_sig_data(inbox_slug, blob, name, mime))
    )
}

/// Stalwart blob ids are short and alphanumeric. Anything else (slashes,
/// dots, "?") would change the download URL we build from it.
pub fn valid_blob(b: &str) -> bool {
    !b.is_empty() && b.len() <= 256 && b.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

/// What may open in the browser, and the exact Content-Type it is sent
/// with. The type in the request is never echoed back: everything else is
/// a download. Never HTML or SVG (they could run script on this origin).
fn inline_type(mime: &str) -> Option<&'static str> {
    Some(match mime.trim().to_ascii_lowercase().as_str() {
        "application/pdf" => "application/pdf",
        "text/plain" => "text/plain; charset=utf-8",
        "image/png" => "image/png",
        "image/jpeg" | "image/jpg" => "image/jpeg",
        "image/gif" => "image/gif",
        "image/webp" => "image/webp",
        "image/avif" => "image/avif",
        "image/bmp" => "image/bmp",
        "audio/mpeg" => "audio/mpeg",
        "audio/ogg" => "audio/ogg",
        "audio/wav" | "audio/x-wav" => "audio/wav",
        "video/mp4" => "video/mp4",
        "video/webm" => "video/webm",
        _ => return None,
    })
}

fn build_message(inbox: &InboxRow, _account: &str, e: &Value, unread: bool, is_sent: bool, show_images: bool, sent_by: Option<Person>) -> Message {
    let mut attachments = Vec::new();
    let mut cids = HashMap::new();
    for a in e["attachments"].as_array().cloned().unwrap_or_default() {
        let blob = sv(&a["blobId"]);
        let name = a["name"].as_str().unwrap_or("attachment").to_string();
        let mime = a["type"].as_str().unwrap_or("application/octet-stream").to_string();
        let url = attachment_url(&inbox.slug, &blob, &name, &mime);
        if let Some(cid) = a["cid"].as_str() {
            cids.insert(cid.trim_matches(['<', '>']).to_string(), url.clone());
            if a["disposition"].as_str() == Some("inline") {
                continue;
            }
        }
        attachments.push(Attachment {
            is_image: mime.starts_with("image/"),
            blob_id: blob,
            name,
            mime_type: mime,
            size: a["size"].as_i64().unwrap_or(0),
            url,
        });
    }
    let text = body_of(e, "textBody").map(|(t, k)| if k == "text/html" { display::html_to_text(&t) } else { t }).unwrap_or_default();
    let raw_html = match body_of(e, "htmlBody") {
        Some((h, k)) if k == "text/html" => h,
        _ => display::text_to_html(&text),
    };
    let (html, has_remote_images) = html::clean(&raw_html, cids, show_images);
    let from = addrs(&e["from"]).into_iter().next().unwrap_or(Address { name: None, email: String::new() });
    let mut from = from;
    if is_sent && from.name.is_none() {
        from.name = Some(inbox.display_name.clone());
    }
    Message {
        id: sv(&e["id"]),
        from,
        to: addrs(&e["to"]),
        cc: addrs(&e["cc"]),
        reply_to: addrs(&e["replyTo"]),
        subject: e["subject"].as_str().unwrap_or("").to_string(),
        received_at: e["receivedAt"]
            .as_str()
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
            .map(|d| d.timestamp_millis())
            .unwrap_or(0),
        preview: e["preview"].as_str().unwrap_or("").to_string(),
        html,
        text,
        has_remote_images,
        attachments,
        unread,
        is_sent,
        sent_by,
        is_draft: e["keywords"].get("$draft").is_some(),
        reply_all: ReplyDefaults::default(),
        reply_sender: ReplyDefaults::default(),
        sender_avatar: None,
        sender_brand: false,
        sender_auth: None,
        sender_domain: String::new(),
    }
}

// ---------------------------------------------------------------------------
// Attachments (signed URL or member session)
// ---------------------------------------------------------------------------

/// GET /api/v1/messages/{inbox}/{email}/original — the message as received
/// (headers and MIME source), shown as plain text in a new tab.
pub async fn original(State(s): State<AppState>, user: CurrentUser, Path((inbox_ref, email_id)): Path<(String, String)>) -> ApiResult<Response> {
    let (inbox, _) = access::require(&s.db, &user, &inbox_ref, Role::Viewer).await?;
    let account = inbox.account()?;
    let r = s.st.jmap(vec![json!(["Email/get", {"accountId": account, "ids": [email_id], "properties": ["blobId"]}, "0"])]).await?;
    let blob = jlist(r.get("0")?).into_iter().next().map(|e| sv(&e["blobId"])).filter(|b| !b.is_empty())
        .ok_or_else(|| AppError::NotFound("Message not found".into()))?;
    let resp = s.st.download(account, &blob, "original.eml", "message/rfc822").await?;
    let mut out = Body::from_stream(resp.bytes_stream()).into_response();
    let h = out.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    h.insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("inline; filename=\"original.eml\""));
    h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    Ok(out)
}

#[derive(Deserialize)]
pub struct AttachmentQuery {
    #[serde(rename = "type")]
    mime: Option<String>,
    exp: Option<i64>,
    sig: Option<String>,
    download: Option<bool>,
}

pub async fn attachment(
    State(s): State<AppState>,
    user: Option<CurrentUser>,
    Path((inbox_ref, blob, name)): Path<(String, String, String)>,
    Query(q): Query<AttachmentQuery>,
) -> ApiResult<Response> {
    if !valid_blob(&blob) {
        return Err(AppError::NotFound("Attachment not found".into()));
    }
    let inbox = access::inbox(&s.db, &inbox_ref).await?;
    let signed = match (q.exp, &q.sig, &q.mime) {
        (Some(exp), Some(sig), Some(mime)) => access::verify(&attachment_sig_data(&inbox.slug, &blob, &name, mime), exp, sig),
        _ => false,
    };
    if !signed {
        let user = user.ok_or(AppError::Unauthorized)?;
        access::require(&s.db, &user, &inbox.id.to_string(), Role::Viewer).await?;
        // A signed link was made by us for a blob of this mailbox. Without
        // one the blob id is whatever the caller wrote: it must be this
        // mailbox's, or a member of one mailbox could read another's files.
        if !s.st.owns_blobs(inbox.account()?, &[blob.as_str()]).await? {
            return Err(AppError::NotFound("Attachment not found".into()));
        }
    }
    let mime = q.mime.unwrap_or_else(|| "application/octet-stream".into());
    let resp = s.st.download(inbox.account()?, &blob, &name, &mime).await?;
    let length = resp.content_length();
    let (ctype, inline) = match inline_type(&mime) {
        Some(t) if !q.download.unwrap_or(false) => (t, true),
        _ => ("application/octet-stream", false),
    };
    let disposition = format!(
        "{}; filename=\"{}\"",
        if inline { "inline" } else { "attachment" },
        name.replace(['"', '\\', '\r', '\n'], "_")
    );
    let mut out = Body::from_stream(resp.bytes_stream()).into_response();
    let h = out.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(ctype));
    // Even if a browser misread a file, nothing in it may run. PDFs are
    // left out: the browser's built-in viewer doesn't work in a sandbox.
    if ctype != "application/pdf" {
        h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; img-src 'self' data:; media-src 'self'; style-src 'unsafe-inline'; sandbox"));
    }
    if let Ok(v) = HeaderValue::from_str(&disposition) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=3600"));
    h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    // Files go out as they are: PDFs, images and archives hardly shrink, and
    // compressing them on the fly (very slow in debug builds) stalled
    // downloads. "identity" makes the compression layer leave them alone,
    // and the length lets the browser show progress.
    h.insert(header::CONTENT_ENCODING, HeaderValue::from_static("identity"));
    if let Some(n) = length {
        h.insert(header::CONTENT_LENGTH, HeaderValue::from(n));
    }
    Ok(out)
}


#[cfg(test)]
mod tests {
    use super::*;

    const ASK: BadgeMsg = (false, Some("human"), false);
    const THANKS: BadgeMsg = (false, Some("human"), true);
    const REPLY: BadgeMsg = (true, None, false);
    const NOTICE: BadgeMsg = (false, Some("auto"), false);

    #[test]
    fn badges() {
        assert_eq!(badge(&[ASK], true), Some(ThreadBadge::NeedsReply));
        // Archived: handled, no longer waiting.
        assert_eq!(badge(&[ASK], false), None);
        assert_eq!(badge(&[ASK, REPLY], true), None);
        assert_eq!(badge(&[ASK, REPLY, THANKS], true), Some(ThreadBadge::NoReplyNeeded));
        assert_eq!(badge(&[NOTICE], true), Some(ThreadBadge::Automatic));
        // A person's question still waits when a notification follows it.
        assert_eq!(badge(&[ASK, NOTICE], true), Some(ThreadBadge::NeedsReply));
        assert_eq!(badge(&[ASK, REPLY, NOTICE], true), Some(ThreadBadge::Automatic));
        assert_eq!(badge(&[(false, Some("bounce"), false)], true), Some(ThreadBadge::Bounce));
        assert_eq!(badge(&[(false, Some("report"), false)], true), Some(ThreadBadge::Report));
        assert_eq!(badge(&[REPLY], true), None);
    }
}

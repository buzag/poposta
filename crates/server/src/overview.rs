//! The Overview of all inboxes: what is mine to do, what nobody has taken
//! and what colleagues are handling, per mailbox.
//!
//! Built on the "Waiting for reply" rule (stats.rs), assignments, shared
//! drafts and live presence. Each conversation gets one status: see `place`.

use crate::access;
use crate::auth::CurrentUser;
use crate::error::ApiResult;
use crate::{stats, threads, workhours, AppState};
use axum::extract::State;
use axum::Json;
use chrono::{DateTime, Datelike, Duration, Utc};
use poposta_api_types::*;
use std::collections::HashMap;
use uuid::Uuid;

/// Rows sent per mailbox of what is free or with colleagues: the others are
/// in Waiting for reply. What is mine is sent whole, as no list has all of
/// it. The counts are always complete.
const MAX_ROWS: usize = 25;

/// A shared draft on a conversation.
struct Draft {
    editor: Person,
    mine: bool,
    /// The editor may send it (a bot or a Drafter leaves that to someone else).
    sender: bool,
    /// Changed within the last working day.
    recent: bool,
}

/// What decides a conversation's status.
#[derive(Default)]
struct Facts {
    in_inbox: bool,
    needs_reply: bool,
    /// Who has it, and whether that is me.
    assignee: Option<(Person, bool)>,
    drafts: Vec<Draft>,
    /// A colleague writing a reply right now.
    replying: Option<Person>,
}

type Placed = (OverviewStatus, OverviewReason, Option<Person>);

/// The first rule that fits wins; None = nothing to do.
fn place(f: Facts) -> Option<Placed> {
    use {OverviewReason as R, OverviewStatus as S};
    if f.in_inbox && matches!(f.assignee, Some((_, true))) {
        return Some((S::Mine, R::AssignedToMe, None));
    }
    if f.drafts.iter().any(|d| d.mine) {
        return Some((S::Mine, R::MyDraft, None));
    }
    if !f.needs_reply {
        return None;
    }
    if let Some(p) = f.replying {
        return Some((S::Team, R::Replying, Some(p)));
    }
    if let Some((p, _)) = f.assignee {
        return Some((S::Team, R::Assigned, Some(p)));
    }
    let mut ready = None;
    for d in f.drafts {
        if d.sender && d.recent {
            return Some((S::Team, R::HasDraft, Some(d.editor)));
        }
        if !d.sender {
            ready = Some(d.editor);
        }
    }
    Some(match ready {
        Some(p) => (S::Free, R::DraftReady, Some(p)),
        None => (S::Free, R::Nobody, None),
    })
}

/// A new message that is not sent yet, so there is no conversation: mine, or
/// one from a bot or a Drafter for someone to send. Colleagues' stay in Drafts.
fn place_new_message(d: Draft) -> Option<Placed> {
    if d.mine {
        Some((OverviewStatus::Mine, OverviewReason::MyDraft, None))
    } else if !d.sender {
        Some((OverviewStatus::Free, OverviewReason::DraftReady, Some(d.editor)))
    } else {
        None
    }
}

struct Row {
    inbox: Uuid,
    /// A conversation, or a draft that has none.
    id: Result<String, Uuid>,
    placed: Placed,
    since: DateTime<Utc>,
}

/// (id, mailbox, conversation, editor id, name, email, changed, may send)
type DraftRow = (Uuid, Uuid, Option<String>, Uuid, String, String, DateTime<Utc>, bool);
/// (mailbox, conversation, in the Inbox, needs a reply, latest, assignee id, name, email, waiting since)
type ThreadRow = (Uuid, String, bool, bool, DateTime<Utc>, Option<Uuid>, Option<String>, Option<String>, Option<DateTime<Utc>>);

pub async fn get(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<Overview>> {
    let inboxes: Vec<_> = access::my_inboxes(&s.db, user.id).await?.into_iter().map(|(i, _)| i).collect();
    let ids: Vec<Uuid> = inboxes.iter().map(|i| i.id).collect();
    let now = Utc::now();

    let drafts: Vec<DraftRow> = sqlx::query_as(
        "SELECT d.id, d.inbox_id, d.thread_id, u.id, u.name, u.email, d.updated_at,
                b.id IS NULL AND COALESCE(m.role, '') <> 'drafter'
         FROM drafts d JOIN users u ON u.id = d.editor_id
         LEFT JOIN bots b ON b.id = d.editor_id
         LEFT JOIN memberships m ON m.principal_id = d.editor_id AND m.inbox_id = d.inbox_id
         WHERE d.inbox_id = ANY($1) ORDER BY d.updated_at DESC",
    )
    .bind(&ids)
    .fetch_all(&s.db)
    .await?;

    let mut rows: Vec<Row> = Vec::new();
    let mut on_thread: HashMap<(Uuid, String), Vec<Draft>> = HashMap::new();
    let mut hours: HashMap<Uuid, Option<workhours::WorkCfg>> = HashMap::new();
    for (id, inbox, thread, editor, name, email, changed, sender) in drafts {
        let mine = editor == user.id;
        // Only a colleague's reply can go stale; loading the hours is skipped otherwise.
        let recent = if mine || !sender || thread.is_none() || now - changed < Duration::hours(1) {
            true
        } else {
            if !hours.contains_key(&inbox) {
                hours.insert(inbox, workhours::load(&s.db, inbox, now.year() - 1..=now.year()).await?);
            }
            is_recent(hours[&inbox].as_ref(), changed, now)
        };
        let d = Draft { editor: access::person(editor, &name, &email), mine, sender, recent };
        match thread {
            Some(t) => on_thread.entry((inbox, t)).or_default().push(d),
            None => rows.extend(place_new_message(d).map(|placed| Row { inbox, id: Err(id), placed, since: changed })),
        }
    }

    let sql = format!(
        "WITH t AS (
            SELECT m.inbox_id, m.thread_id, bool_or(m.in_inbox) AS in_inbox, max(m.received_at) AS latest
            FROM mail_index m WHERE NOT m.is_draft AND (m.inbox_id, m.thread_id) IN (
                SELECT inbox_id, thread_id FROM mail_index WHERE inbox_id = ANY($2) AND in_inbox
                UNION SELECT inbox_id, thread_id FROM drafts WHERE inbox_id = ANY($2) AND editor_id = $1 AND thread_id IS NOT NULL)
            GROUP BY m.inbox_id, m.thread_id HAVING NOT bool_and(m.in_trash OR m.in_spam)),
         w AS (SELECT t.*, ({waiting}) AS waiting FROM t)
         SELECT w.inbox_id, w.thread_id, w.in_inbox, w.waiting, w.latest, u.id, u.name, u.email,
            (SELECT min(h.received_at) FROM mail_index h
             WHERE w.waiting AND h.inbox_id = w.inbox_id AND h.thread_id = w.thread_id AND h.kind = 'human'
               AND NOT h.is_sent AND NOT h.is_draft AND NOT h.in_trash AND NOT h.in_spam
               AND NOT EXISTS (SELECT 1 FROM mail_index o WHERE o.inbox_id = h.inbox_id AND o.thread_id = h.thread_id
                   AND o.is_sent AND NOT o.is_draft AND NOT o.in_trash AND NOT o.in_spam AND o.received_at > h.received_at))
         FROM w LEFT JOIN assignments a ON a.inbox_id = w.inbox_id AND a.thread_id = w.thread_id AND {member}
         LEFT JOIN users u ON u.id = a.assignee_id
         WHERE w.waiting OR a.assignee_id = $1
            OR EXISTS (SELECT 1 FROM drafts d WHERE d.inbox_id = w.inbox_id AND d.thread_id = w.thread_id AND d.editor_id = $1)",
        waiting = stats::WAITING_COND,
        member = access::ASSIGNEE_IS_MEMBER,
    );
    let found: Vec<ThreadRow> = sqlx::query_as(&sql).bind(user.id).bind(&ids).fetch_all(&s.db).await?;
    for (inbox, thread, in_inbox, needs_reply, latest, who, name, email, since) in found {
        let replying = s.hub.active(inbox, &thread, Some(user.id)).into_iter().find(|e| e.activity != Activity::Viewing).map(|e| e.person);
        let facts = Facts {
            in_inbox,
            needs_reply,
            assignee: who.map(|id| (access::person(id, &name.unwrap_or_default(), &email.unwrap_or_default()), id == user.id)),
            drafts: on_thread.remove(&(inbox, thread.clone())).unwrap_or_default(),
            replying,
        };
        if let Some(placed) = place(facts) {
            rows.push(Row { inbox, id: Ok(thread), placed, since: since.unwrap_or(latest) });
        }
    }

    // Count everything, then keep the longest waiting rows.
    rows.sort_by_key(|r| (r.placed.0, r.since));
    let mut counts: HashMap<(Uuid, OverviewStatus), usize> = HashMap::new();
    rows.retain(|r| {
        let n = counts.entry((r.inbox, r.placed.0)).or_default();
        *n += 1;
        r.placed.0 == OverviewStatus::Mine || *n <= MAX_ROWS
    });

    let threads: Vec<(Uuid, String)> = rows.iter().filter_map(|r| r.id.as_ref().ok().map(|t| (r.inbox, t.clone()))).collect();
    let new_messages: Vec<Uuid> = rows.iter().filter_map(|r| r.id.as_ref().err().copied()).collect();
    let mut summaries: HashMap<(String, String), ThreadSummary> = HashMap::new();
    let mut found = threads::summaries_of(&s, &user, &inboxes, &threads).await?;
    if !new_messages.is_empty() {
        found.extend(threads::draft_summaries(&s, &inboxes, Some(&new_messages)).await?.threads);
    }
    for t in found {
        summaries.insert((t.inbox_id.clone(), t.thread_id.clone()), t);
    }

    let mut out: Vec<OverviewInbox> = inboxes
        .iter()
        .map(|i| {
            let n = |st| counts.get(&(i.id, st)).copied().unwrap_or(0) as i64;
            OverviewInbox {
                inbox_id: i.id.to_string(),
                mine: n(OverviewStatus::Mine),
                free: n(OverviewStatus::Free),
                team: n(OverviewStatus::Team),
                items: vec![],
            }
        })
        .collect();
    for r in rows {
        let inbox = r.inbox.to_string();
        let id = r.id.unwrap_or_else(|d| format!("draft:{d}"));
        // Gone since the first query: leave it out.
        let Some(thread) = summaries.remove(&(inbox.clone(), id)) else { continue };
        let (status, reason, person) = r.placed;
        if let Some(b) = out.iter_mut().find(|b| b.inbox_id == inbox) {
            b.items.push(OverviewItem { thread, status, reason, person, since: r.since.timestamp_millis() });
        }
    }
    // Stable: mailboxes stay in name order within each group.
    out.sort_by_key(|b| (b.mine == 0, b.free == 0, b.team == 0));
    Ok(Json(Overview { inboxes: out }))
}

/// Changed less than one working day ago (24 hours without working hours).
fn is_recent(hours: Option<&workhours::WorkCfg>, changed: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    match hours.map(|h| (h, h.day_secs())) {
        Some((h, day)) if day > 0 => h.working_secs(changed, now) < day,
        _ => now - changed < Duration::hours(24),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use {OverviewReason as R, OverviewStatus as S};

    fn person(name: &str) -> Person {
        access::person(Uuid::new_v4(), name, "x@example.com")
    }
    fn draft(mine: bool, sender: bool, recent: bool) -> Draft {
        Draft { editor: person("Ana"), mine, sender, recent }
    }
    fn waiting() -> Facts {
        Facts { in_inbox: true, needs_reply: true, ..Default::default() }
    }
    fn kind(f: Facts) -> Option<(S, R)> {
        place(f).map(|p| (p.0, p.1))
    }

    #[test]
    fn mine_wins_over_everything() {
        let f = Facts { assignee: Some((person("Me"), true)), replying: Some(person("Ben")), ..waiting() };
        assert_eq!(kind(f), Some((S::Mine, R::AssignedToMe)));
        let f = Facts { assignee: Some((person("Ben"), false)), drafts: vec![draft(false, true, true), draft(true, true, false)], ..waiting() };
        assert_eq!(kind(f), Some((S::Mine, R::MyDraft)));
        // Assigned to me counts without a question too, but not once archived.
        let f = |in_inbox| Facts { in_inbox, assignee: Some((person("Me"), true)), ..Default::default() };
        assert_eq!(kind(f(true)), Some((S::Mine, R::AssignedToMe)));
        assert_eq!(kind(f(false)), None);
    }

    #[test]
    fn nothing_to_do_without_a_question() {
        assert_eq!(kind(Facts { in_inbox: true, ..Default::default() }), None);
        let f = Facts { in_inbox: true, assignee: Some((person("Ben"), false)), drafts: vec![draft(false, true, true)], ..Default::default() };
        assert_eq!(kind(f), None);
    }

    #[test]
    fn colleagues() {
        let f = Facts { replying: Some(person("Ben")), assignee: Some((person("Ana"), false)), ..waiting() };
        let (status, reason, who) = place(f).unwrap();
        assert_eq!((status, reason, who.unwrap().name.as_str()), (S::Team, R::Replying, "Ben"));
        assert_eq!(kind(Facts { assignee: Some((person("Ana"), false)), ..waiting() }), Some((S::Team, R::Assigned)));
        assert_eq!(kind(Facts { drafts: vec![draft(false, true, true)], ..waiting() }), Some((S::Team, R::HasDraft)));
    }

    #[test]
    fn nobody_on_it() {
        assert_eq!(kind(waiting()), Some((S::Free, R::Nobody)));
        // An abandoned draft doesn't hold the conversation.
        assert_eq!(kind(Facts { drafts: vec![draft(false, true, false)], ..waiting() }), Some((S::Free, R::Nobody)));
        // A bot's or a Drafter's draft waits for someone to send it.
        assert_eq!(kind(Facts { drafts: vec![draft(false, false, true)], ..waiting() }), Some((S::Free, R::DraftReady)));
        // Unless a colleague is writing one too.
        assert_eq!(kind(Facts { drafts: vec![draft(false, false, true), draft(false, true, true)], ..waiting() }), Some((S::Team, R::HasDraft)));
    }

    #[test]
    fn new_messages() {
        let kind = |d| place_new_message(d).map(|p| (p.0, p.1));
        assert_eq!(kind(draft(true, true, true)), Some((S::Mine, R::MyDraft)));
        assert_eq!(kind(draft(false, false, true)), Some((S::Free, R::DraftReady)));
        assert_eq!(kind(draft(false, true, true)), None);
    }

    #[test]
    fn drafts_go_stale_after_a_working_day() {
        let at = |s: &str| s.parse::<DateTime<Utc>>().unwrap();
        assert!(is_recent(None, at("2026-12-01T10:00:00Z"), at("2026-12-02T09:00:00Z")));
        assert!(!is_recent(None, at("2026-12-01T10:00:00Z"), at("2026-12-02T11:00:00Z")));
        // Monday to Friday, 9 to 17: Friday 16:00 is still recent on Monday 15:00.
        let mut hours = [Some((540, 1020)); 7];
        hours[5] = None;
        hours[6] = None;
        let cfg = workhours::WorkCfg { tz: chrono_tz::UTC, hours, off: Default::default(), extra_work: Default::default() };
        assert!(is_recent(Some(&cfg), at("2026-12-04T16:00:00Z"), at("2026-12-07T15:00:00Z")));
        assert!(!is_recent(Some(&cfg), at("2026-12-04T16:00:00Z"), at("2026-12-07T16:30:00Z")));
    }
}

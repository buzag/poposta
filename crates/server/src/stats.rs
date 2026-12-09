//! Mailbox statistics and the "Waiting for reply" view.
//!
//! A conversation waits for a reply while it is in the Inbox and the last
//! message that counts (one we sent, or one a person wrote: automatic mail
//! and bounces are skipped) came in and is not just a "thank you". Archiving
//! a conversation is how people say it is done.
//!
//! Everyone in a mailbox sees the team's totals and their own numbers;
//! PoPosta admins also see each person's. Times are wall-clock time, and
//! also working time when the mailbox has working hours set.

use crate::access;
use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError};
use crate::AppState;
use axum::extract::{Path, Query, State};
use axum::Json;
use chrono::{DateTime, Datelike, Duration, Utc};
use poposta_api_types::*;
use poposta_core::classify::{self, Kind};
use serde::Deserialize;
use std::collections::HashMap;
use uuid::Uuid;

/// The last message of conversation `t` that counts came in from a person
/// and is not a plain "thank you".
macro_rules! waiting_last {
    () => {
        "EXISTS (SELECT 1 FROM (SELECT l.is_sent, l.closing FROM mail_index l
            WHERE l.inbox_id = t.inbox_id AND l.thread_id = t.thread_id AND NOT l.is_draft AND NOT l.in_trash
              AND NOT l.in_spam AND (l.is_sent OR l.kind = 'human')
            ORDER BY l.received_at DESC LIMIT 1) x WHERE NOT x.is_sent AND NOT x.closing)"
    };
}

/// Condition on a thread row `t` (inbox_id, thread_id, in_inbox) of the thread list.
pub const WAITING_COND: &str = concat!("t.in_inbox AND ", waiting_last!());

pub async fn waiting_count(db: &sqlx::PgPool, inbox: Uuid) -> ApiResult<i64> {
    let (n,): (i64,) = sqlx::query_as(concat!(
        "SELECT count(*) FROM (SELECT DISTINCT inbox_id, thread_id FROM mail_index WHERE inbox_id = $1 AND in_inbox) t WHERE ",
        waiting_last!()
    ))
    .bind(inbox)
    .fetch_one(db)
    .await?;
    Ok(n)
}

#[derive(Deserialize)]
pub struct StatsQuery {
    period: Option<String>,
}

fn median(v: &mut [i64]) -> Option<i64> {
    if v.is_empty() {
        return None;
    }
    v.sort_unstable();
    let n = v.len();
    Some(if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2 })
}

type MsgRow = (String, String, DateTime<Utc>, bool, Option<String>, bool, String, Option<String>, String);

/// GET /api/v1/inboxes/{inbox}/stats?period=week|month
pub async fn get(State(s): State<AppState>, user: CurrentUser, Path(inbox): Path<String>, Query(q): Query<StatsQuery>) -> ApiResult<Json<MailboxStats>> {
    let (inbox, role) = access::require(&s.db, &user, &inbox, Role::Viewer).await?;
    let period = if q.period.as_deref() == Some("month") { "month" } else { "week" };
    let since = Utc::now() - Duration::days(if period == "month" { 30 } else { 7 });

    // Received mail by kind, and per day.
    let daily_rows: Vec<(String, Option<String>, i64)> = sqlx::query_as(
        "SELECT to_char(date_trunc('day', received_at), 'YYYY-MM-DD'), kind, count(*) FROM mail_index
         WHERE inbox_id = $1 AND received_at >= $2 AND NOT is_sent AND NOT is_draft AND NOT in_spam
         GROUP BY 1, 2 ORDER BY 1",
    )
    .bind(inbox.id)
    .bind(since)
    .fetch_all(&s.db)
    .await?;
    let (mut received_human, mut received_automatic, mut received_bounces) = (0, 0, 0);
    let mut days: Vec<DayCount> = Vec::new();
    let mut day = since.date_naive();
    while day <= Utc::now().date_naive() {
        days.push(DayCount { day: day.format("%Y-%m-%d").to_string(), human: 0, automatic: 0 });
        day = day.succ_opt().unwrap_or(day);
        if days.len() > 40 {
            break;
        }
    }
    for (d, kind, n) in daily_rows {
        let slot = days.iter_mut().find(|x| x.day == d);
        match kind.as_deref() {
            Some("auto") => {
                received_automatic += n;
                if let Some(x) = slot {
                    x.automatic += n;
                }
            }
            Some("bounce") => received_bounces += n,
            // DMARC and TLS reports: processed under Server health, not mail.
            Some("report") => {}
            // Not classified yet counts as a person's mail.
            _ => {
                received_human += n;
                if let Some(x) = slot {
                    x.human += n;
                }
            }
        }
    }

    // Who sent what (PoPosta's own send log; mail sent from other clients
    // counts for the team only).
    let authors: HashMap<String, Uuid> = sqlx::query_as::<_, (String, Uuid)>(
        "SELECT email_id, principal_id FROM audit_log
         WHERE inbox_id = $1 AND action = 'message.sent' AND email_id IS NOT NULL AND principal_id IS NOT NULL
           AND at >= $2 - interval '1 day'",
    )
    .bind(inbox.id)
    .bind(since)
    .fetch_all(&s.db)
    .await?
    .into_iter()
    .collect();

    // Every message of the conversations that moved in the period, in order.
    let msgs: Vec<MsgRow> = sqlx::query_as(
        "SELECT m.thread_id, m.email_id, m.received_at, m.is_sent, m.kind, m.closing, m.subject, m.from_name, m.from_email
         FROM mail_index m
         WHERE m.inbox_id = $1 AND NOT m.is_draft AND NOT m.in_spam
           AND m.thread_id IN (SELECT thread_id FROM mail_index WHERE inbox_id = $1 AND received_at >= $2)
         ORDER BY m.thread_id, m.received_at",
    )
    .bind(inbox.id)
    .bind(since)
    .fetch_all(&s.db)
    .await?;

    // Working hours (with holidays) of the years the answered messages fall in.
    let first = msgs.iter().map(|m| m.2).min().unwrap_or(since);
    let work = crate::workhours::load(&s.db, inbox.id, first.year()..=Utc::now().year()).await?;

    let mut replies_team = 0i64;
    let mut sent_by: HashMap<Uuid, i64> = HashMap::new();
    let mut times_team: Vec<i64> = Vec::new();
    let mut times_by: HashMap<Uuid, Vec<i64>> = HashMap::new();
    let mut work_team: Vec<i64> = Vec::new();
    let mut work_by: HashMap<Uuid, Vec<i64>> = HashMap::new();
    let mut current_thread = String::new();
    let mut pending: Option<DateTime<Utc>> = None;
    for (thread, email_id, at, is_sent, kind, closing, ..) in &msgs {
        if *thread != current_thread {
            current_thread = thread.clone();
            pending = None;
        }
        if *is_sent {
            let author = authors.get(email_id).copied();
            if *at >= since {
                replies_team += 1;
                if let Some(a) = author {
                    *sent_by.entry(a).or_default() += 1;
                }
                if let Some(p) = pending {
                    let secs = (*at - p).num_seconds().max(0);
                    times_team.push(secs);
                    if let Some(a) = author {
                        times_by.entry(a).or_default().push(secs);
                    }
                    if let Some(w) = &work {
                        let ws = w.working_secs(p, *at);
                        work_team.push(ws);
                        if let Some(a) = author {
                            work_by.entry(a).or_default().push(ws);
                        }
                    }
                }
            }
            pending = None;
        } else if kind.as_deref().is_none_or(|k| k == "human") && !closing && pending.is_none() {
            pending = Some(*at);
        }
    }
    let answered_team = times_team.len() as i64;
    let median_response_team_secs = median(&mut times_team);
    let mut mine = times_by.get(&user.id).cloned().unwrap_or_default();
    let answered_mine = mine.len() as i64;
    let median_response_mine_secs = median(&mut mine);
    let replies_mine = sent_by.get(&user.id).copied().unwrap_or(0);
    let median_response_team_work_secs = median(&mut work_team);
    let median_response_mine_work_secs = work_by.get_mut(&user.id).and_then(|v| median(v));

    let people = if user.is_admin {
        let ids: Vec<Uuid> = sent_by.keys().copied().collect();
        let rows: Vec<(Uuid, String, String)> = sqlx::query_as("SELECT id, name, email FROM users WHERE id = ANY($1)")
            .bind(&ids)
            .fetch_all(&s.db)
            .await?;
        let mut list: Vec<PersonStats> = rows
            .into_iter()
            .map(|(id, name, email)| PersonStats {
                person: access::person(id, &name, &email),
                replies: sent_by.get(&id).copied().unwrap_or(0),
                median_response_secs: times_by.get_mut(&id).and_then(|v| median(v)),
                median_work_secs: work_by.get_mut(&id).and_then(|v| median(v)),
            })
            .collect();
        list.sort_by(|a, b| b.replies.cmp(&a.replies).then_with(|| a.person.name.cmp(&b.person.name)));
        Some(list)
    } else {
        None
    };

    let (waiting_total, waiting) = waiting_list(&s.db, inbox.id).await?;
    let now = Utc::now().timestamp_millis();
    let older = |h: i64| waiting.iter().filter(|w| now - w.since > h * 3_600_000).count() as i64;
    let (waiting_over_day, waiting_over_3_days) = (older(24), older(72));

    let top_automatic: Vec<SenderCount> = sqlx::query_as::<_, (String, Option<String>, i64)>(
        "SELECT from_email, max(from_name), count(*) FROM mail_index
         WHERE inbox_id = $1 AND kind = 'auto' AND NOT in_spam AND NOT is_sent AND received_at >= $2
         GROUP BY from_email ORDER BY 3 DESC, 1 LIMIT 10",
    )
    .bind(inbox.id)
    .bind(since)
    .fetch_all(&s.db)
    .await?
    .into_iter()
    .map(|(email, name, count)| SenderCount { email, name: name.unwrap_or_default(), count })
    .collect();

    Ok(Json(MailboxStats {
        period: period.into(),
        since: since.timestamp_millis(),
        received_human,
        received_automatic,
        received_bounces,
        daily: days,
        replies_team,
        replies_mine,
        answered_team,
        median_response_team_secs,
        answered_mine,
        median_response_mine_secs,
        work_hours_set: work.is_some(),
        median_response_team_work_secs,
        median_response_mine_work_secs,
        people,
        waiting_total,
        waiting_over_day,
        waiting_over_3_days,
        waiting: waiting.into_iter().take(50).collect(),
        top_automatic,
        can_correct: role >= Role::User,
    }))
}

/// Conversations waiting for a reply, oldest first, with when the person's
/// turn started.
async fn waiting_list(db: &sqlx::PgPool, inbox: Uuid) -> ApiResult<(i64, Vec<WaitingThread>)> {
    let msgs: Vec<MsgRow> = sqlx::query_as(
        "SELECT m.thread_id, m.email_id, m.received_at, m.is_sent, m.kind, m.closing, m.subject, m.from_name, m.from_email
         FROM mail_index m
         WHERE m.inbox_id = $1 AND NOT m.is_draft AND NOT m.in_trash AND NOT m.in_spam
           AND m.thread_id IN (SELECT thread_id FROM mail_index WHERE inbox_id = $1 AND in_inbox)
         ORDER BY m.thread_id, m.received_at",
    )
    .bind(inbox)
    .fetch_all(db)
    .await?;
    let mut out: Vec<WaitingThread> = Vec::new();
    let mut i = 0;
    while i < msgs.len() {
        let thread = &msgs[i].0;
        let mut j = i;
        let subject = msgs[i].6.clone();
        let mut pending: Option<DateTime<Utc>> = None;
        let mut last: Option<&MsgRow> = None;
        while j < msgs.len() && msgs[j].0 == *thread {
            let m = &msgs[j];
            if m.3 {
                pending = None;
                last = Some(m);
            } else if m.4.as_deref().is_none_or(|k| k == "human") {
                if !m.5 && pending.is_none() {
                    pending = Some(m.2);
                }
                last = Some(m);
            }
            j += 1;
        }
        if let (Some(l), Some(p)) = (last, pending) {
            if !l.3 && !l.5 {
                out.push(WaitingThread {
                    thread_id: thread.clone(),
                    subject: if subject.is_empty() { "(no subject)".into() } else { subject },
                    from_name: l.7.clone().unwrap_or_default(),
                    from_email: l.8.clone(),
                    since: p.timestamp_millis(),
                });
            }
        }
        i = j;
    }
    out.sort_by_key(|w| w.since);
    Ok((out.len() as i64, out))
}

/// PUT /api/v1/inboxes/{inbox}/sender-kinds — "this sender is automatic" or
/// "is a person": remembered for the mailbox and applied to its mail.
pub async fn set_sender_kind(
    State(s): State<AppState>,
    user: CurrentUser,
    Path(inbox): Path<String>,
    Json(req): Json<SenderKindUpdate>,
) -> ApiResult<Json<ActionResult>> {
    let (inbox, _) = access::require(&s.db, &user, &inbox, Role::User).await?;
    let sender = req.sender.trim().to_lowercase();
    let kind = match Kind::parse(&req.kind) {
        Some(k @ (Kind::Human | Kind::Auto)) => k,
        _ => return Err(AppError::BadRequest("kind must be human or auto".into())),
    };
    let valid = if let Some(d) = sender.strip_prefix('@') {
        d.contains('.') && !d.contains('@')
    } else {
        poposta_core::recipients::valid(&sender)
    };
    if !valid || sender.len() > 320 {
        return Err(AppError::BadRequest("Enter an address or @domain".into()));
    }
    sqlx::query(
        "INSERT INTO sender_kinds (inbox_id, sender, kind, set_by) VALUES ($1, $2, $3, $4)
         ON CONFLICT (inbox_id, sender) DO UPDATE SET kind = EXCLUDED.kind, set_by = EXCLUDED.set_by, set_at = now()",
    )
    .bind(inbox.id)
    .bind(&sender)
    .bind(kind.as_str())
    .bind(user.id)
    .execute(&s.db)
    .await?;
    // Apply it to the mail already here (bounces stay bounces).
    let matches = if sender.starts_with('@') { "right(from_email, length($2)) = $2" } else { "from_email = $2" };
    let rows: Vec<(String, String, String)> = sqlx::query_as(&format!(
        "SELECT email_id, thread_id, preview FROM mail_index
         WHERE inbox_id = $1 AND {matches} AND NOT is_sent AND NOT is_draft AND kind IS DISTINCT FROM 'bounce' AND kind IS DISTINCT FROM 'report'"
    ))
    .bind(inbox.id)
    .bind(&sender)
    .fetch_all(&s.db)
    .await?;
    let mut threads: Vec<String> = Vec::new();
    for (email_id, thread, preview) in &rows {
        let closing = kind == Kind::Human && classify::is_closing(preview);
        sqlx::query("UPDATE mail_index SET kind = $3, closing = $4 WHERE inbox_id = $1 AND email_id = $2")
            .bind(inbox.id)
            .bind(email_id)
            .bind(kind.as_str())
            .bind(closing)
            .execute(&s.db)
            .await?;
        if !threads.contains(thread) {
            threads.push(thread.clone());
        }
    }
    crate::admin::audit(&s.db, Some(user.id), Some(inbox.id), "sender.kind_set", None, Some(&format!("{sender}: {}", kind.as_str())), "web").await?;
    if !threads.is_empty() {
        s.hub.threads_changed(inbox.id, threads, vec![]).await;
    }
    let what = if kind == Kind::Auto { "automatic" } else { "from a person" };
    Ok(Json(ActionResult { undo_token: None, message: format!("Mail from {sender} now counts as {what}") }))
}

#[cfg(test)]
mod tests {
    use super::median;

    #[test]
    fn medians() {
        assert_eq!(median(&mut []), None);
        assert_eq!(median(&mut [5]), Some(5));
        assert_eq!(median(&mut [9, 1, 5]), Some(5));
        assert_eq!(median(&mut [1, 3, 9, 100]), Some(6));
    }
}

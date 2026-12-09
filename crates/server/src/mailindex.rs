//! Keeps `mail_index` in step with Stalwart using JMAP change tracking.
//! Stalwart pushes StateChange events; each changed inbox runs Email/changes
//! and the result is fanned out to clients as ThreadsChanged.

use crate::access::{self, Boxes, InboxRow};
use crate::error::ApiResult;
use crate::AppState;
use chrono::{DateTime, Utc};
use poposta_core::classify::{self, Kind};
use poposta_core::subaddress;
use poposta_stalwart::{list, s};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::{mpsc, Mutex};
use uuid::Uuid;

pub const EMAIL_PROPS: &[&str] = &[
    "id", "threadId", "mailboxIds", "keywords", "receivedAt", "from", "to", "cc", "subject", "preview",
    "hasAttachment", "messageId", "header:Authentication-Results:asText:all",
    // For telling people from machines (statistics, "Waiting for reply").
    // Headers defined by RFC 5322/2369 allow only their parsed form or raw
    // (RFC 8621 4.1.2), so those are read raw.
    "header:Auto-Submitted:asText", "header:Precedence:asText", "header:List-Id:asText",
    "header:List-Unsubscribe:asRaw", "header:Feedback-ID:asText", "header:X-Auto-Response-Suppress:asText",
    "header:Return-Path:asRaw", "header:Content-Type:asRaw", "header:X-SES-Outgoing:asText",
    "header:X-Mailgun-Sid:asText", "header:X-SG-EID:asText", "header:X-MC-User:asText", "header:X-PM-Message-Id:asText",
];

/// Header fields that only bulk-mail services add.
const BULK_HEADERS: &[&str] = &[
    "header:X-SES-Outgoing:asText", "header:X-Mailgun-Sid:asText", "header:X-SG-EID:asText", "header:X-MC-User:asText",
    "header:X-PM-Message-Id:asText",
];

fn locks() -> &'static std::sync::Mutex<HashMap<Uuid, Arc<Mutex<()>>>> {
    static L: OnceLock<std::sync::Mutex<HashMap<Uuid, Arc<Mutex<()>>>>> = OnceLock::new();
    L.get_or_init(Default::default)
}

fn lock_for(inbox: Uuid) -> Arc<Mutex<()>> {
    locks().lock().unwrap().entry(inbox).or_default().clone()
}

pub fn spawn(state: AppState) {
    let (tx, mut rx) = mpsc::channel::<HashMap<String, Vec<String>>>(256);
    let st = state.st.clone();
    tokio::spawn(async move { st.watch(tx).await });

    // Push-driven sync.
    let s2 = state.clone();
    tokio::spawn(async move {
        while let Some(changed) = rx.recv().await {
            let mut accounts: HashSet<String> = changed.into_keys().collect();
            // Coalesce bursts (a send touches several objects at once).
            tokio::time::sleep(Duration::from_millis(150)).await;
            while let Ok(more) = rx.try_recv() {
                accounts.extend(more.into_keys());
            }
            let inboxes = match access::all_inboxes(&s2.db).await {
                Ok(i) => i,
                Err(e) => {
                    tracing::warn!(error = %e, "load inboxes");
                    continue;
                }
            };
            for inbox in inboxes {
                if inbox.stalwart_account_id.as_ref().is_some_and(|a| accounts.contains(a)) {
                    if let Err(e) = sync_inbox(&s2, &inbox).await {
                        tracing::warn!(inbox = %inbox.slug, error = %e, "sync failed");
                    }
                }
            }
        }
    });

    // Mail indexed before classification existed.
    let s3 = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(20)).await;
        if let Err(e) = backfill_kinds(&s3).await {
            tracing::warn!(error = %e, "classifying older mail failed");
        }
    });

    // Safety net: resolve new accounts and resync everything every minute.
    tokio::spawn(async move {
        loop {
            if let Err(e) = sync_all(&state).await {
                tracing::warn!(error = %e, "periodic sync failed");
            }
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
}

pub async fn sync_all(state: &AppState) -> ApiResult<()> {
    resolve_accounts(state).await?;
    for inbox in access::all_inboxes(&state.db).await? {
        if inbox.stalwart_account_id.is_some() {
            if let Err(e) = sync_inbox(state, &inbox).await {
                tracing::warn!(inbox = %inbox.slug, error = %e, "sync failed");
            }
        }
    }
    Ok(())
}

/// Maps each inbox to the JMAP account id the service session sees for it.
pub async fn resolve_accounts(state: &AppState) -> ApiResult<()> {
    let accounts = state.st.service_accounts().await?;
    for inbox in access::all_inboxes(&state.db).await? {
        let found = accounts.iter().find(|a| !a.is_personal && a.name.eq_ignore_ascii_case(&inbox.address));
        let id = found.map(|a| a.id.clone());
        if id != inbox.stalwart_account_id {
            sqlx::query("UPDATE inboxes SET stalwart_account_id = $2 WHERE id = $1")
                .bind(inbox.id)
                .bind(&id)
                .execute(&state.db)
                .await?;
        }
    }
    Ok(())
}

/// Refreshes the mailbox cache and makes sure an Archive mailbox exists.
async fn sync_mailboxes(state: &AppState, inbox: &InboxRow, account: &str) -> ApiResult<()> {
    let r = state
        .st
        .jmap(vec![json!(["Mailbox/get", {"accountId": account, "properties": ["name", "role", "parentId"]}, "0"])])
        .await?;
    let mut boxes = list(r.get("0")?);
    if !boxes.iter().any(|b| b["role"] == "archive") {
        let r = state
            .st
            .jmap(vec![json!(["Mailbox/set", {"accountId": account, "create": {"a": {"name": "Archive", "role": "archive"}}}, "0"])])
            .await?;
        let id = s(&r.set_ok("0")?["created"]["a"]["id"]);
        boxes.push(json!({"id": id, "name": "Archive", "role": "archive"}));
    }
    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM mailboxes WHERE inbox_id = $1").bind(inbox.id).execute(&mut *tx).await?;
    for b in &boxes {
        sqlx::query("INSERT INTO mailboxes (inbox_id, mailbox_id, name, role) VALUES ($1, $2, $3, $4)")
            .bind(inbox.id)
            .bind(s(&b["id"]))
            .bind(s(&b["name"]))
            .bind(b["role"].as_str())
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Brings one inbox's index up to date. Serialised per inbox.
pub async fn sync_inbox(state: &AppState, inbox: &InboxRow) -> ApiResult<()> {
    let lock = lock_for(inbox.id);
    let _guard = lock.lock().await;
    let account = inbox.account()?.to_string();
    sync_mailboxes(state, inbox, &account).await?;
    let boxes = access::boxes(&state.db, inbox.id).await?;

    let since: Option<(Option<String>,)> = sqlx::query_as("SELECT email_state FROM mail_sync_state WHERE inbox_id = $1")
        .bind(inbox.id)
        .fetch_optional(&state.db)
        .await?;
    let since = since.and_then(|(s,)| s);

    let mut changed_threads: HashSet<String> = HashSet::new();
    let mut new_threads: HashSet<String> = HashSet::new();
    let mut created: Vec<Value> = Vec::new();

    let new_state = match since {
        None => full_sync(state, inbox, &account, &boxes, &mut changed_threads).await?,
        Some(st) => {
            let mut st = st;
            loop {
                let r = state
                    .st
                    .jmap(vec![json!(["Email/changes", {"accountId": account, "sinceState": st, "maxChanges": 500}, "0"])])
                    .await?;
                let body = match r.get("0") {
                    Ok(b) => b.clone(),
                    Err(poposta_stalwart::Error::Method { kind, .. }) if kind == "cannotCalculateChanges" => {
                        tracing::info!(inbox = %inbox.slug, "change state expired; full resync");
                        break full_sync(state, inbox, &account, &boxes, &mut changed_threads).await?;
                    }
                    Err(e) => return Err(e.into()),
                };
                let ids_of = |k: &str| -> Vec<String> {
                    body[k].as_array().map(|a| a.iter().map(s).collect()).unwrap_or_default()
                };
                let created_ids = ids_of("created");
                let mut fetch = created_ids.clone();
                fetch.extend(ids_of("updated"));
                let destroyed = ids_of("destroyed");

                if !destroyed.is_empty() {
                    let gone: Vec<(String,)> = sqlx::query_as(
                        "DELETE FROM mail_index WHERE inbox_id = $1 AND email_id = ANY($2) RETURNING thread_id",
                    )
                    .bind(inbox.id)
                    .bind(&destroyed)
                    .fetch_all(&state.db)
                    .await?;
                    changed_threads.extend(gone.into_iter().map(|(t,)| t));
                }
                if !fetch.is_empty() {
                    let known: Vec<(String,)> =
                        sqlx::query_as("SELECT DISTINCT thread_id FROM mail_index WHERE inbox_id = $1")
                            .bind(inbox.id)
                            .fetch_all(&state.db)
                            .await?;
                    let known: HashSet<String> = known.into_iter().map(|(t,)| t).collect();
                    for chunk in fetch.chunks(200) {
                        let emails = get_emails(state, &account, chunk).await?;
                        for e in &emails {
                            let tid = s(&e["threadId"]);
                            let is_new = created_ids.contains(&s(&e["id"]));
                            if is_new && !known.contains(&tid) {
                                new_threads.insert(tid.clone());
                            }
                            if is_new {
                                created.push(e.clone());
                            }
                            changed_threads.insert(tid);
                            upsert_or_skip(state, inbox.id, &account, &boxes, e).await;
                        }
                    }
                }
                st = s(&body["newState"]);
                if !body["hasMoreChanges"].as_bool().unwrap_or(false) {
                    break st;
                }
            }
        }
    };

    sqlx::query(
        "INSERT INTO mail_sync_state (inbox_id, email_state, synced_at) VALUES ($1, $2, now())
         ON CONFLICT (inbox_id) DO UPDATE SET email_state = EXCLUDED.email_state, synced_at = now()",
    )
    .bind(inbox.id)
    .bind(&new_state)
    .execute(&state.db)
    .await?;

    if !created.is_empty() {
        if let Err(e) = auto_label(state, inbox, &account, &boxes, &created).await {
            tracing::warn!(inbox = %inbox.slug, error = %e, "plus-address labelling failed");
        }
        crate::push::new_mail(state, inbox, created.iter().map(|e| s(&e["id"])).collect(), new_threads.clone());
    }

    if !changed_threads.is_empty() {
        state
            .hub
            .threads_changed(inbox.id, changed_threads.into_iter().collect(), new_threads.into_iter().collect())
            .await;
    }
    Ok(())
}

async fn get_emails(state: &AppState, account: &str, ids: &[String]) -> ApiResult<Vec<Value>> {
    let r = state
        .st
        .jmap(vec![json!(["Email/get", {"accountId": account, "ids": ids, "properties": EMAIL_PROPS}, "0"])])
        .await?;
    let mut emails = list(r.get("0")?);
    emails.iter_mut().for_each(strip_nul);
    Ok(emails)
}

/// Removes NUL characters from every string of a message. A sender can put
/// one in a subject or a name (an encoded word decodes to it); Postgres
/// accepts it in neither text nor jsonb, and one such mail must not stop the
/// mailbox from syncing.
fn strip_nul(v: &mut Value) {
    match v {
        Value::String(t) if t.contains('\0') => t.retain(|c| c != '\0'),
        Value::Array(a) => a.iter_mut().for_each(strip_nul),
        Value::Object(o) => o.values_mut().for_each(strip_nul),
        _ => {}
    }
}

/// Indexes one message. A message that can't be stored is logged and left
/// out: the rest of the mailbox still syncs.
async fn upsert_or_skip(state: &AppState, inbox: Uuid, account: &str, boxes: &Boxes, e: &Value) {
    if let Err(err) = upsert(state, inbox, account, boxes, e).await {
        tracing::warn!(%inbox, email = %s(&e["id"]), error = ?err, "sync: could not index a message, skipping it");
    }
}

async fn full_sync(
    state: &AppState,
    inbox: &InboxRow,
    account: &str,
    boxes: &Boxes,
    changed: &mut HashSet<String>,
) -> ApiResult<String> {
    // Take the state first so nothing between query and get is lost.
    let r = state
        .st
        .jmap(vec![json!(["Email/get", {"accountId": account, "ids": [], "properties": ["id"]}, "0"])])
        .await?;
    let start_state = s(&r.get("0")?["state"]);
    let mut all_ids: Vec<String> = Vec::new();
    let mut position = 0;
    loop {
        let r = state
            .st
            .jmap(vec![json!(["Email/query", {"accountId": account, "sort": [{"property": "receivedAt", "isAscending": false}], "position": position, "limit": 1000}, "0"])])
            .await?;
        let ids: Vec<String> = r.get("0")?["ids"].as_array().map(|a| a.iter().map(s).collect()).unwrap_or_default();
        if ids.is_empty() {
            break;
        }
        position += ids.len();
        all_ids.extend(ids);
    }
    for chunk in all_ids.chunks(200) {
        for e in get_emails(state, account, chunk).await? {
            changed.insert(s(&e["threadId"]));
            upsert_or_skip(state, inbox.id, account, boxes, &e).await;
        }
    }
    let stale: Vec<(String,)> = sqlx::query_as(
        "DELETE FROM mail_index WHERE inbox_id = $1 AND NOT (email_id = ANY($2)) RETURNING thread_id",
    )
    .bind(inbox.id)
    .bind(&all_ids)
    .fetch_all(&state.db)
    .await?;
    changed.extend(stale.into_iter().map(|(t,)| t));
    tracing::info!(inbox = %inbox.slug, emails = all_ids.len(), "full sync complete");
    Ok(start_state)
}

fn addresses(v: &Value) -> Value {
    Value::Array(
        v.as_array()
            .map(|a| a.iter().map(|x| json!({"name": x["name"], "email": x["email"]})).collect())
            .unwrap_or_default(),
    )
}

async fn upsert(state: &AppState, inbox: Uuid, account: &str, boxes: &Boxes, e: &Value) -> ApiResult<()> {
    let mailbox_ids: Vec<String> = e["mailboxIds"].as_object().map(|m| m.keys().cloned().collect()).unwrap_or_default();
    let keywords: Vec<String> = e["keywords"].as_object().map(|m| m.keys().cloned().collect()).unwrap_or_default();
    let has = |id: &str| !id.is_empty() && mailbox_ids.iter().any(|m| m == id);
    let labels: Vec<String> = mailbox_ids.iter().filter(|m| !boxes.is_system(m)).cloned().collect();
    let received: DateTime<Utc> = e["receivedAt"]
        .as_str()
        .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(Utc::now);
    let from = &e["from"][0];
    let is_sent = has(&boxes.sent);
    let is_draft = has(&boxes.drafts) || keywords.iter().any(|k| k == "$draft");
    let to = addresses(&e["to"]);
    let cc = addresses(&e["cc"]);
    // Did our MTA verify the sender (DMARC)? Only for mail that came in.
    let auth = (!is_sent && !is_draft).then(|| {
        crate::sender_avatars::auth_from_headers(&e["header:Authentication-Results:asText:all"], from["email"].as_str().unwrap_or(""))
    });
    // Person, machine or bounce? And is it just a "thank you"?
    let (kind, closing) = if is_sent || is_draft {
        (None, false)
    } else {
        let kind = classify_email(&state.db, inbox, e).await?;
        let closing = kind == Kind::Human && classify::is_closing(e["preview"].as_str().unwrap_or(""));
        (Some(kind.as_str()), closing)
    };
    // was_sent: the row was already indexed as sent mail. Mail sent through
    // PoPosta is indexed first as a held draft and becomes sent mail later.
    let (inserted, was_sent): (bool, bool) = sqlx::query_as(
        "WITH old AS (SELECT is_sent AND NOT is_draft AS was_sent FROM mail_index WHERE inbox_id = $1 AND email_id = $2)
         INSERT INTO mail_index (inbox_id, email_id, thread_id, received_at, mailbox_ids, keywords, from_name, from_email,
            to_json, cc_json, subject, preview, has_attachment, message_id, is_sent, is_draft, in_inbox, in_trash, in_spam, labels, auth,
            kind, closing, trashed_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23, CASE WHEN $18 OR $19 THEN now() END)
         ON CONFLICT (inbox_id, email_id) DO UPDATE SET thread_id = EXCLUDED.thread_id, mailbox_ids = EXCLUDED.mailbox_ids,
            keywords = EXCLUDED.keywords, is_sent = EXCLUDED.is_sent, is_draft = EXCLUDED.is_draft, in_inbox = EXCLUDED.in_inbox,
            in_trash = EXCLUDED.in_trash, in_spam = EXCLUDED.in_spam, labels = EXCLUDED.labels, preview = EXCLUDED.preview,
            auth = COALESCE(EXCLUDED.auth, mail_index.auth), kind = EXCLUDED.kind, closing = EXCLUDED.closing,
            trashed_at = CASE WHEN EXCLUDED.in_trash OR EXCLUDED.in_spam THEN COALESCE(mail_index.trashed_at, now()) END
         RETURNING (xmax = 0), COALESCE((SELECT was_sent FROM old), false)",
    )
    .bind(inbox)
    .bind(s(&e["id"]))
    .bind(s(&e["threadId"]))
    .bind(received)
    .bind(&mailbox_ids)
    .bind(&keywords)
    .bind(from["name"].as_str())
    .bind(from["email"].as_str().unwrap_or("").to_lowercase())
    .bind(sqlx::types::Json(&to))
    .bind(sqlx::types::Json(&cc))
    .bind(e["subject"].as_str().unwrap_or(""))
    .bind(e["preview"].as_str().unwrap_or(""))
    .bind(e["hasAttachment"].as_bool().unwrap_or(false))
    .bind(e["messageId"][0].as_str())
    .bind(is_sent)
    .bind(is_draft)
    .bind(has(&boxes.inbox))
    .bind(has(&boxes.trash))
    .bind(has(&boxes.junk))
    .bind(&labels)
    .bind(auth)
    .bind(kind)
    .bind(closing)
    .fetch_one(&state.db)
    .await?;
    // Newly sent mail (new, or a held draft that just went out): its
    // recipients go into the address book.
    if is_sent && !is_draft && !was_sent {
        if let Err(err) = crate::contacts::record_sent(&state.db, inbox, &to, &cc, received).await {
            tracing::warn!(%err, "address book update failed");
        }
    }
    // A bounce: addresses that could not be delivered leave the address book.
    let from_email = from["email"].as_str().unwrap_or("").to_lowercase();
    let bounce = crate::contacts::is_bounce(&from_email, e["subject"].as_str().unwrap_or(""));
    if inserted && !is_sent && !is_draft && bounce {
        if let Err(err) = forget_bounced(state, inbox, account, &s(&e["id"])).await {
            tracing::warn!(%err, "address book bounce check failed");
        }
    }
    // Newly received mail (a reply, typically): fill in or refresh the
    // sender's name in the address book.
    if inserted && !is_sent && !is_draft && !bounce && !has(&boxes.junk) {
        let email = from["email"].as_str().unwrap_or("").to_lowercase();
        let name = from["name"].as_str().unwrap_or("");
        if let Err(err) = crate::contacts::record_received(&state.db, inbox, &email, name).await {
            tracing::warn!(%err, "address book update failed");
        }
    }
    Ok(())
}

/// Classifies one received message (JMAP Email with EMAIL_PROPS). A
/// person's correction for the sender or its domain wins over the rules.
pub async fn classify_email(db: &sqlx::PgPool, inbox: Uuid, e: &Value) -> ApiResult<Kind> {
    // DMARC and TLS reports first: a sender marked by hand doesn't change that.
    if classify::is_mail_report(e["subject"].as_str().unwrap_or(""), e["header:Content-Type:asRaw"].as_str()) {
        return Ok(Kind::Report);
    }
    let from_email = e["from"][0]["email"].as_str().unwrap_or("").trim().to_lowercase();
    let domain = from_email.rsplit_once('@').map(|(_, d)| format!("@{d}")).unwrap_or_default();
    let (by_address, by_domain, wrote): (Option<String>, Option<String>, bool) = sqlx::query_as(
        "SELECT (SELECT kind FROM sender_kinds WHERE inbox_id = $1 AND sender = $2),
                (SELECT kind FROM sender_kinds WHERE inbox_id = $1 AND sender = $3),
                EXISTS (SELECT 1 FROM contacts WHERE inbox_id = $1 AND email = $2 AND use_count > 0)",
    )
    .bind(inbox)
    .bind(&from_email)
    .bind(&domain)
    .fetch_one(db)
    .await?;
    if let Some(k) = by_address.or(by_domain).as_deref().and_then(Kind::parse) {
        return Ok(k);
    }
    let h = |name: &str| e[name].as_str();
    Ok(classify::classify(&classify::Signals {
        from_email: &from_email,
        subject: e["subject"].as_str().unwrap_or(""),
        auto_submitted: h("header:Auto-Submitted:asText"),
        precedence: h("header:Precedence:asText"),
        list_id: h("header:List-Id:asText"),
        list_unsubscribe: h("header:List-Unsubscribe:asRaw"),
        feedback_id: h("header:Feedback-ID:asText"),
        auto_response_suppress: h("header:X-Auto-Response-Suppress:asText"),
        return_path: h("header:Return-Path:asRaw"),
        content_type: h("header:Content-Type:asRaw"),
        bulk_sender_header: BULK_HEADERS.iter().any(|b| h(b).is_some_and(|v| !v.trim().is_empty())),
        we_wrote_to_them: wrote,
    }))
}

/// Classifies mail indexed before classification existed (newest first,
/// a few thousand per mailbox per start).
pub async fn backfill_kinds(state: &AppState) -> ApiResult<()> {
    for inbox in access::all_inboxes(&state.db).await? {
        let Some(account) = inbox.stalwart_account_id.clone() else { continue };
        let ids: Vec<(String,)> = sqlx::query_as(
            "SELECT email_id FROM mail_index WHERE inbox_id = $1 AND kind IS NULL AND NOT is_sent AND NOT is_draft
             ORDER BY received_at DESC LIMIT 5000",
        )
        .bind(inbox.id)
        .fetch_all(&state.db)
        .await?;
        let ids: Vec<String> = ids.into_iter().map(|(i,)| i).collect();
        let mut done = 0;
        for chunk in ids.chunks(200) {
            for e in get_emails(state, &account, chunk).await? {
                let kind = classify_email(&state.db, inbox.id, &e).await?;
                let closing = kind == Kind::Human && classify::is_closing(e["preview"].as_str().unwrap_or(""));
                sqlx::query("UPDATE mail_index SET kind = $3, closing = $4 WHERE inbox_id = $1 AND email_id = $2")
                    .bind(inbox.id)
                    .bind(s(&e["id"]))
                    .bind(kind.as_str())
                    .bind(closing)
                    .execute(&state.db)
                    .await?;
                done += 1;
            }
        }
        if done > 0 {
            tracing::info!(inbox = %inbox.slug, messages = done, "classified older mail");
        }
    }
    Ok(())
}

/// Reads a bounce's text and drops the failed addresses from the address book.
async fn forget_bounced(state: &AppState, inbox: Uuid, account: &str, email_id: &str) -> ApiResult<()> {
    let r = state
        .st
        .jmap(vec![json!(["Email/get", {
            "accountId": account, "ids": [email_id], "properties": ["textBody", "bodyValues", "bodyStructure"],
            "fetchTextBodyValues": true, "maxBodyValueBytes": 100_000
        }, "0"])])
        .await?;
    let e = list(r.get("0")?).into_iter().next().unwrap_or_default();
    // Only a real delivery report (RFC 3464) counts: anyone can write
    // "Undelivered" in a subject and list addresses in the text.
    if !e["bodyStructure"]["type"].as_str().is_some_and(|t| t.eq_ignore_ascii_case("multipart/report")) {
        return Ok(());
    }
    let mut text = String::new();
    for part in e["textBody"].as_array().into_iter().flatten() {
        if let Some(v) = part["partId"].as_str().and_then(|id| e["bodyValues"][id]["value"].as_str()) {
            text.push_str(v);
            text.push('\n');
        }
    }
    crate::contacts::forget_failed(&state.db, inbox, &crate::contacts::addresses_in(&text)).await
}

/// sales+invoices@ -> label "invoices". By default only existing labels are
/// applied; with auto-create on, missing labels are created up to the cap.
async fn auto_label(state: &AppState, inbox: &InboxRow, account: &str, boxes: &Boxes, created: &[Value]) -> ApiResult<()> {
    let own = access::own_addresses(&state.db, inbox).await?;
    let labels: Vec<(String, String)> = sqlx::query_as(
        "SELECT mailbox_id, name FROM mailboxes WHERE inbox_id = $1 AND role IS NULL",
    )
    .bind(inbox.id)
    .fetch_all(&state.db)
    .await?;
    let mut label_ids: HashMap<String, String> = labels.into_iter().map(|(id, n)| (n.to_lowercase(), id)).collect();
    let mut updates = serde_json::Map::new();
    for e in created {
        let in_inbox = e["mailboxIds"].get(&boxes.inbox).is_some();
        if !in_inbox {
            continue;
        }
        let mut details = Vec::new();
        for field in ["to", "cc"] {
            for a in e[field].as_array().cloned().unwrap_or_default() {
                let rcpt = a["email"].as_str().unwrap_or("");
                for base in &own {
                    if let Some(d) = subaddress::detail_for(base, rcpt) {
                        details.push(d);
                    }
                }
            }
        }
        for d in details {
            let id = match label_ids.get(&d) {
                Some(id) => id.clone(),
                None if inbox.autolabel_mode == "create" && (label_ids.len() as i32) < inbox.label_cap => {
                    let r = state
                        .st
                        .jmap(vec![json!(["Mailbox/set", {"accountId": account, "create": {"l": {"name": d}}}, "0"])])
                        .await?;
                    let id = s(&r.set_ok("0")?["created"]["l"]["id"]);
                    label_ids.insert(d.clone(), id.clone());
                    id
                }
                None => continue,
            };
            updates.insert(s(&e["id"]), json!({ format!("mailboxIds/{id}"): true }));
        }
    }
    if !updates.is_empty() {
        let r = state
            .st
            .jmap(vec![json!(["Email/set", {"accountId": account, "update": updates}, "0"])])
            .await?;
        r.set_ok("0")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::strip_nul;
    use serde_json::json;

    #[test]
    fn nul_characters_are_removed_from_every_string() {
        let mut e = json!({"subject": "Hi\u{0}Hi", "from": [{"name": "A\u{0}B", "email": "a@x.test"}], "preview": "ok", "size": 3});
        strip_nul(&mut e);
        assert_eq!(e, json!({"subject": "HiHi", "from": [{"name": "AB", "email": "a@x.test"}], "preview": "ok", "size": 3}));
    }
}

//! Address book: one per mailbox, shared by everyone in it. Recipients of
//! mail sent from the mailbox are added on their own (and counted, so people
//! you write to often come first in suggestions); entries can also be added,
//! renamed and deleted by hand.

use crate::access;
use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError};
use crate::AppState;
use axum::extract::{Path, Query, State};
use axum::Json;
use chrono::{DateTime, Utc};
use poposta_api_types::{ActionResult, Contact, ContactIds, ContactInput, Role};
use poposta_core::recipients;
use serde::Deserialize;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Deserialize, Default)]
pub struct ContactQuery {
    /// Mailbox slug, address or id; "all" (default) for every mailbox I'm in.
    pub inbox: Option<String>,
    /// Matches name or email.
    pub q: Option<String>,
    /// Suggestions: one entry per address, the given mailbox's first.
    #[serde(default)]
    pub suggest: bool,
    pub limit: Option<i64>,
    /// "custom" (named or added by hand) or "auto"; anything else: both.
    pub kind: Option<String>,
}

type Row = (Uuid, Uuid, String, String, String, bool, i32, Option<DateTime<Utc>>);

fn to_contact(r: Row) -> Contact {
    Contact {
        id: r.0.to_string(),
        inbox_id: r.1.to_string(),
        inbox_slug: r.2,
        email: r.3,
        name: r.4,
        auto: r.5,
        use_count: r.6,
        last_used: r.7.map(|t| t.timestamp_millis()),
    }
}

/// GET /api/v1/contacts?inbox=&q=&suggest=&limit=
pub async fn list(State(s): State<AppState>, user: CurrentUser, Query(q): Query<ContactQuery>) -> ApiResult<Json<Vec<Contact>>> {
    Ok(Json(find(&s.db, &user, q).await?))
}

pub async fn find(db: &PgPool, user: &CurrentUser, q: ContactQuery) -> ApiResult<Vec<Contact>> {
    let mine: Vec<Uuid> = access::my_inboxes(db, user.id).await?.into_iter().map(|(i, _)| i.id).collect();
    let focus = match q.inbox.as_deref().map(str::trim).filter(|i| !i.is_empty() && *i != "all") {
        Some(r) => Some(access::require(db, user, r, Role::Viewer).await?.0.id),
        None => None,
    };
    // Suggestions draw on every mailbox I'm in; the address book page shows one.
    let scope: Vec<Uuid> = match (focus, q.suggest) {
        (Some(id), false) => vec![id],
        _ => mine,
    };
    let limit = q.limit.unwrap_or(if q.suggest { 8 } else { 500 }).clamp(1, 2000);
    let text = q.q.as_deref().map(str::trim).unwrap_or("").to_lowercase();
    let like = format!("%{}%", text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
    let prefix = format!("{}%", text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT c.id, c.inbox_id, i.slug, c.email, c.name, c.auto, c.use_count, c.last_used
         FROM contacts c JOIN inboxes i ON i.id = c.inbox_id
         WHERE c.inbox_id = ANY($1) AND ($2 = '' OR c.email LIKE $3 OR lower(c.name) LIKE $3)
           AND ($8 = '' OR ($8 = 'custom' AND NOT c.auto) OR ($8 = 'auto' AND c.auto))
         ORDER BY
           CASE WHEN $2 <> '' AND (c.email LIKE $4 OR lower(c.name) LIKE $4 OR lower(c.name) LIKE '% ' || $4) THEN 0 ELSE 1 END,
           CASE WHEN c.inbox_id = $5 THEN 0 ELSE 1 END,
           CASE WHEN $6 THEN -c.use_count ELSE 0 END,
           CASE WHEN $6 THEN NULL ELSE lower(COALESCE(NULLIF(c.name, ''), c.email)) END,
           c.last_used DESC NULLS LAST
         LIMIT $7",
    )
    .bind(&scope)
    .bind(&text)
    .bind(&like)
    .bind(&prefix)
    .bind(focus)
    .bind(q.suggest)
    .bind(if q.suggest { limit * 4 } else { limit })
    .bind(match q.kind.as_deref() {
        Some("custom") => "custom",
        Some("auto") => "auto",
        _ => "",
    })
    .fetch_all(db)
    .await?;
    let mut out: Vec<Contact> = Vec::new();
    for r in rows {
        if q.suggest && out.iter().any(|c| c.email == r.3) {
            continue;
        }
        out.push(to_contact(r));
        if out.len() as i64 >= limit {
            break;
        }
    }
    Ok(out)
}

fn clean(input: &ContactInput) -> ApiResult<(String, String)> {
    let email = input.email.trim().trim_matches(['<', '>']).to_lowercase();
    if !recipients::valid(&email) {
        return Err(AppError::BadRequest("Enter a valid email address".into()));
    }
    let name = input.name.trim().to_string();
    if name.chars().count() > 200 {
        return Err(AppError::BadRequest("The name is too long".into()));
    }
    Ok((email, name))
}

async fn get_row(db: &PgPool, id: Uuid) -> ApiResult<Row> {
    sqlx::query_as(
        "SELECT c.id, c.inbox_id, i.slug, c.email, c.name, c.auto, c.use_count, c.last_used
         FROM contacts c JOIN inboxes i ON i.id = c.inbox_id WHERE c.id = $1",
    )
    .bind(id)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| AppError::NotFound("Contact not found".into()))
}

/// POST /api/v1/inboxes/{inbox}/contacts — add (or update the name of) an entry.
pub async fn create(State(s): State<AppState>, user: CurrentUser, Path(inbox): Path<String>, Json(input): Json<ContactInput>) -> ApiResult<Json<Contact>> {
    let (inbox, _) = access::require(&s.db, &user, &inbox, Role::Drafter).await?;
    let (email, name) = clean(&input)?;
    let (id,): (Uuid,) = sqlx::query_as(
        "INSERT INTO contacts (id, inbox_id, email, name, auto) VALUES ($1, $2, $3, $4, false)
         ON CONFLICT (inbox_id, email) DO UPDATE SET name = CASE WHEN EXCLUDED.name <> '' THEN EXCLUDED.name ELSE contacts.name END, auto = false
         RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(inbox.id)
    .bind(&email)
    .bind(&name)
    .fetch_one(&s.db)
    .await?;
    Ok(Json(to_contact(get_row(&s.db, id).await?)))
}

async fn editable(db: &PgPool, user: &CurrentUser, id: &str) -> ApiResult<Row> {
    let id = Uuid::parse_str(id).map_err(|_| AppError::NotFound("Contact not found".into()))?;
    let row = get_row(db, id).await?;
    access::require(db, user, &row.1.to_string(), Role::Drafter).await?;
    Ok(row)
}

/// PUT /api/v1/contacts/{id}
pub async fn update(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>, Json(input): Json<ContactInput>) -> ApiResult<Json<Contact>> {
    let row = editable(&s.db, &user, &id).await?;
    let (email, name) = clean(&input)?;
    let res = sqlx::query("UPDATE contacts SET email = $2, name = $3, auto = false WHERE id = $1")
        .bind(row.0)
        .bind(&email)
        .bind(&name)
        .execute(&s.db)
        .await;
    if let Err(sqlx::Error::Database(e)) = &res {
        if e.is_unique_violation() {
            return Err(AppError::Conflict(format!("{email} is already in this address book")));
        }
    }
    res?;
    Ok(Json(to_contact(get_row(&s.db, row.0).await?)))
}

/// POST /api/v1/contacts/automatic — entries named by hand go back to being
/// kept automatically: replies may update their names from now on.
pub async fn make_automatic(State(s): State<AppState>, user: CurrentUser, Json(req): Json<ContactIds>) -> ApiResult<Json<ActionResult>> {
    let mut ids = Vec::new();
    for id in &req.ids {
        ids.push(editable(&s.db, &user, id).await?.0);
    }
    let r = sqlx::query("UPDATE contacts SET auto = true WHERE id = ANY($1) AND NOT auto")
        .bind(&ids)
        .execute(&s.db)
        .await?;
    let n = r.rows_affected();
    Ok(Json(ActionResult {
        undo_token: None,
        message: match n {
            0 => "Already automatic".to_string(),
            1 => "1 contact is automatic again".to_string(),
            n => format!("{n} contacts are automatic again"),
        },
    }))
}

/// DELETE /api/v1/contacts/{id}
pub async fn delete(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<ActionResult>> {
    let row = editable(&s.db, &user, &id).await?;
    sqlx::query("DELETE FROM contacts WHERE id = $1").bind(row.0).execute(&s.db).await?;
    Ok(Json(ActionResult {
        undo_token: None,
        message: format!("{} removed from the address book", row.3),
    }))
}

/// A delivery failure notice ("bounce") from a mail server.
pub fn is_bounce(from_email: &str, subject: &str) -> bool {
    let local = from_email.split('@').next().unwrap_or("");
    let s = subject.to_lowercase();
    matches!(local, "mailer-daemon" | "postmaster")
        || s.starts_with("undeliver")
        || s.contains("delivery status notification (failure)")
        || ((s.contains("delivery") || s.contains("deliver ")) && (s.contains("fail") || s.contains("returned")))
}

/// Email addresses mentioned in a text, lowercase and once each.
pub fn addresses_in(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in text.split(|c: char| c.is_whitespace() || "<>()[]\"',;:".contains(c)) {
        let a = raw.trim_matches(|c: char| c == '.' || c == '\'').to_lowercase();
        let a = a.strip_prefix("mailto").unwrap_or(&a).to_string();
        if a.contains('@') && recipients::valid(&a) && !out.contains(&a) {
            out.push(a);
        }
    }
    out
}

/// Addresses that bounced: automatic entries go (they were only there
/// because someone wrote to them); entries added or edited by hand stay.
pub async fn forget_failed(db: &PgPool, inbox: Uuid, addresses: &[String]) -> ApiResult<()> {
    if addresses.is_empty() {
        return Ok(());
    }
    let r = sqlx::query("DELETE FROM contacts WHERE inbox_id = $1 AND email = ANY($2) AND auto")
        .bind(inbox)
        .bind(addresses)
        .execute(db)
        .await?;
    if r.rows_affected() > 0 {
        tracing::info!(removed = r.rows_affected(), "bounced addresses left the address book");
    }
    Ok(())
}

/// Clean display name from a mail header: no quotes, not just the address.
pub fn header_name(name: &str, email: &str) -> String {
    let n = name.trim().trim_matches(['"', '\'', ' ']).trim();
    if n.is_empty() || n.contains('@') || n.eq_ignore_ascii_case(email) {
        String::new()
    } else {
        n.to_string()
    }
}

/// Mail from someone already in the address book: an entry without a name
/// gets theirs, and entries kept automatically follow name changes. Entries
/// someone named by hand are only filled in, never renamed.
pub async fn record_received(db: &PgPool, inbox: Uuid, email: &str, name: &str) -> ApiResult<()> {
    let name = header_name(name, email);
    if name.is_empty() || !recipients::valid(email) {
        return Ok(());
    }
    sqlx::query("UPDATE contacts SET name = $3 WHERE inbox_id = $1 AND email = $2 AND name <> $3 AND (name = '' OR auto)")
        .bind(inbox)
        .bind(email)
        .bind(&name)
        .execute(db)
        .await?;
    Ok(())
}

/// Mail sent from the mailbox: its recipients go into the address book.
pub async fn record_sent(db: &PgPool, inbox: Uuid, to: &serde_json::Value, cc: &serde_json::Value, at: DateTime<Utc>) -> ApiResult<()> {
    // Never the mailbox's own addresses.
    let own: Vec<(String,)> = sqlx::query_as(
        "SELECT lower(address) FROM inboxes WHERE id = $1 UNION SELECT lower(address) FROM inbox_aliases WHERE inbox_id = $1",
    )
    .bind(inbox)
    .fetch_all(db)
    .await?;
    let own: Vec<String> = own.into_iter().map(|(a,)| a).collect();
    let people: Vec<(String, String)> = to
        .as_array()
        .into_iter()
        .chain(cc.as_array())
        .flatten()
        .map(|p| {
            let email = p["email"].as_str().unwrap_or("").trim().to_lowercase();
            let name = header_name(p["name"].as_str().unwrap_or(""), &email);
            (email, name)
        })
        .collect();
    let people_emails: Vec<String> = people.iter().map(|(e, _)| e.clone()).collect();
    for (email, name) in people {
        if !recipients::valid(&email) || own.iter().any(|o| o.eq_ignore_ascii_case(&email)) {
            continue;
        }
        sqlx::query(
            "INSERT INTO contacts (id, inbox_id, email, name, use_count, last_used) VALUES ($1, $2, $3, $4, 1, $5)
             ON CONFLICT (inbox_id, email) DO UPDATE SET
               use_count = contacts.use_count + 1,
               last_used = GREATEST(contacts.last_used, EXCLUDED.last_used),
               name = CASE WHEN contacts.auto AND EXCLUDED.name <> '' THEN EXCLUDED.name ELSE contacts.name END",
        )
        .bind(Uuid::new_v4())
        .bind(inbox)
        .bind(&email)
        .bind(&name)
        .bind(at)
        .execute(db)
        .await?;
    }
    // Replies address people by email only; a name they used when writing
    // to the mailbox fills in what is missing.
    sqlx::query(
        "UPDATE contacts c SET name = s.name
         FROM (
             SELECT DISTINCT ON (lower(from_email)) lower(from_email) AS email, btrim(from_name, ' \"''') AS name
             FROM mail_index
             WHERE inbox_id = $1 AND NOT is_sent AND NOT is_draft AND NOT in_spam
               AND COALESCE(from_name, '') <> '' AND lower(from_email) = ANY($2)
             ORDER BY lower(from_email), received_at DESC
         ) s
         WHERE c.inbox_id = $1 AND c.email = s.email AND c.name = '' AND s.name <> '' AND position('@' in s.name) = 0",
    )
    .bind(inbox)
    .bind(&people_emails)
    .execute(db)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounces_and_their_addresses() {
        assert!(is_bounce("mailer-daemon@poposta.com", "Failed to deliver message"));
        assert!(is_bounce("x@y.com", "Undelivered Mail Returned to Sender"));
        assert!(is_bounce("mailer-daemon@googlemail.com", "Delivery Status Notification (Failure)"));
        assert!(!is_bounce("anna@example.com", "Re: delivery of the chairs"));
        let text = "Your message could not be delivered to the following recipients:\n\n<michdora1129@gmail.com> (host 'gmail-smtp-in.l.google.com' rejected command 'RCPT TO:<michdora1129@gmail.com>' with code 550)";
        assert_eq!(addresses_in(text), vec!["michdora1129@gmail.com".to_string()]);
    }

    #[test]
    fn names_from_headers() {
        assert_eq!(header_name("\"Anna Kovacs\"", "anna@x.com"), "Anna Kovacs");
        assert_eq!(header_name("anna@x.com", "anna@x.com"), "");
    }
}

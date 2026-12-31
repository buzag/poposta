//! Inbox lookup and the single permission check every path goes through.

use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError};
use poposta_api_types::{Person, Role};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::sync::OnceLock;
use uuid::Uuid;

#[derive(sqlx::FromRow, Clone, Debug)]
pub struct InboxRow {
    pub id: Uuid,
    pub slug: String,
    pub address: String,
    pub display_name: String,
    pub domain: String,
    pub stalwart_principal_id: String,
    pub stalwart_account_id: Option<String>,
    pub autolabel_mode: String,
    pub label_cap: i32,
    pub icon: Option<String>,
}

impl InboxRow {
    pub fn account(&self) -> ApiResult<&str> {
        self.stalwart_account_id
            .as_deref()
            .ok_or_else(|| AppError::Conflict("This inbox is still being provisioned".into()))
    }
    pub fn mark(&self) -> String {
        poposta_core::display::initials(&self.display_name)
    }
}

const INBOX_COLS: &str =
    "id, slug, address, display_name, domain, stalwart_principal_id, stalwart_account_id, autolabel_mode, label_cap, icon";

pub async fn inbox(db: &PgPool, reference: &str) -> ApiResult<InboxRow> {
    let row = if let Ok(id) = Uuid::parse_str(reference) {
        sqlx::query_as::<_, InboxRow>(&format!("SELECT {INBOX_COLS} FROM inboxes WHERE id = $1"))
            .bind(id)
            .fetch_optional(db)
            .await?
    } else {
        sqlx::query_as::<_, InboxRow>(&format!("SELECT {INBOX_COLS} FROM inboxes WHERE slug = $1 OR address = $1"))
            .bind(reference.to_lowercase())
            .fetch_optional(db)
            .await?
    };
    row.ok_or_else(|| AppError::NotFound("Inbox not found".into()))
}

pub async fn all_inboxes(db: &PgPool) -> ApiResult<Vec<InboxRow>> {
    Ok(sqlx::query_as::<_, InboxRow>(&format!("SELECT {INBOX_COLS} FROM inboxes ORDER BY display_name"))
        .fetch_all(db)
        .await?)
}

pub async fn role_in(db: &PgPool, user: Uuid, inbox: Uuid) -> ApiResult<Option<Role>> {
    // A membership; for bots, else their role in every mailbox.
    let (r,): (Option<String>,) = sqlx::query_as(
        "SELECT COALESCE((SELECT role FROM memberships WHERE principal_id = $1 AND inbox_id = $2),
                         (SELECT all_mailboxes_role FROM bots WHERE id = $1))",
    )
    .bind(user)
    .bind(inbox)
    .fetch_one(db)
    .await?;
    Ok(r.and_then(|r| Role::parse(&r)))
}

/// SQL: the person of assignment `a` can still open its mailbox (as role_in).
/// Leaving a mailbox keeps the assignments, but they hold nothing any more.
pub const ASSIGNEE_IS_MEMBER: &str = "(EXISTS (SELECT 1 FROM memberships am WHERE am.principal_id = a.assignee_id AND am.inbox_id = a.inbox_id)
    OR EXISTS (SELECT 1 FROM bots ab WHERE ab.id = a.assignee_id AND ab.all_mailboxes_role IS NOT NULL))";

/// Resolves the inbox and checks the user's role is at least `min`.
pub async fn require(db: &PgPool, user: &CurrentUser, inbox_ref: &str, min: Role) -> ApiResult<(InboxRow, Role)> {
    let inbox = inbox(db, inbox_ref).await?;
    let role = role_in(db, user.id, inbox.id)
        .await?
        .ok_or_else(|| AppError::Forbidden("You are not a member of this inbox".into()))?;
    if role < min {
        return Err(AppError::Forbidden(format!("{} role required", min.label())));
    }
    Ok((inbox, role))
}

/// Inboxes the user belongs to, with roles.
pub async fn my_inboxes(db: &PgPool, user: Uuid) -> ApiResult<Vec<(InboxRow, Role)>> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as("SELECT inbox_id, role FROM memberships WHERE principal_id = $1")
        .bind(user)
        .fetch_all(db)
        .await?;
    // Bots can have a role in every mailbox; their memberships win.
    let everywhere: Option<(Option<String>,)> = sqlx::query_as("SELECT all_mailboxes_role FROM bots WHERE id = $1").bind(user).fetch_optional(db).await?;
    let everywhere = everywhere.and_then(|(r,)| r).and_then(|r| Role::parse(&r));
    let mut out = Vec::new();
    for inbox in all_inboxes(db).await? {
        let role = rows.iter().find(|(id, _)| *id == inbox.id).and_then(|(_, r)| Role::parse(r)).or(everywhere);
        if let Some(role) = role {
            out.push((inbox, role));
        }
    }
    Ok(out)
}

pub async fn aliases(db: &PgPool, inbox: Uuid) -> ApiResult<Vec<String>> {
    let rows: Vec<(String,)> = sqlx::query_as("SELECT address FROM inbox_aliases WHERE inbox_id = $1 ORDER BY address")
        .bind(inbox)
        .fetch_all(db)
        .await?;
    Ok(rows.into_iter().map(|(a,)| a).collect())
}

pub async fn alias_infos(db: &PgPool, inbox: Uuid) -> ApiResult<Vec<poposta_api_types::AliasInfo>> {
    let rows: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT address, display_name FROM inbox_aliases WHERE inbox_id = $1 ORDER BY address")
            .bind(inbox)
            .fetch_all(db)
            .await?;
    Ok(rows
        .into_iter()
        .map(|(address, display_name)| poposta_api_types::AliasInfo { address, display_name: display_name.filter(|n| !n.trim().is_empty()) })
        .collect())
}

/// The From name for an address of this inbox (alias name, else mailbox name).
pub async fn from_name(db: &PgPool, inbox: &InboxRow, address: &str) -> ApiResult<String> {
    let alias = alias_infos(db, inbox.id).await?.into_iter().find(|a| a.address.eq_ignore_ascii_case(address));
    Ok(alias.and_then(|a| a.display_name).unwrap_or_else(|| inbox.display_name.clone()))
}

/// The inbox address followed by its aliases.
pub async fn own_addresses(db: &PgPool, inbox: &InboxRow) -> ApiResult<Vec<String>> {
    let mut v = vec![inbox.address.clone()];
    v.extend(aliases(db, inbox.id).await?);
    Ok(v)
}

/// Mailbox ids of the special-use mailboxes in an inbox's Stalwart account.
#[derive(Clone, Debug, Default)]
pub struct Boxes {
    pub inbox: String,
    pub archive: String,
    pub sent: String,
    pub drafts: String,
    pub trash: String,
    pub junk: String,
}

impl Boxes {
    pub fn is_system(&self, id: &str) -> bool {
        [&self.inbox, &self.archive, &self.sent, &self.drafts, &self.trash, &self.junk].iter().any(|b| b.as_str() == id)
    }
}

pub async fn boxes(db: &PgPool, inbox: Uuid) -> ApiResult<Boxes> {
    let rows: Vec<(String, Option<String>)> = sqlx::query_as("SELECT mailbox_id, role FROM mailboxes WHERE inbox_id = $1")
        .bind(inbox)
        .fetch_all(db)
        .await?;
    let mut b = Boxes::default();
    for (id, role) in rows {
        match role.as_deref() {
            Some("inbox") => b.inbox = id,
            Some("archive") => b.archive = id,
            Some("sent") => b.sent = id,
            Some("drafts") => b.drafts = id,
            Some("trash") => b.trash = id,
            Some("junk") => b.junk = id,
            _ => {}
        }
    }
    if b.inbox.is_empty() || b.archive.is_empty() || b.sent.is_empty() || b.drafts.is_empty() {
        return Err(AppError::Conflict("This inbox is still being provisioned".into()));
    }
    Ok(b)
}

pub fn person(id: Uuid, name: &str, email: &str) -> Person {
    Person {
        id: id.to_string(),
        name: name.to_string(),
        email: email.to_string(),
        initials: poposta_core::display::initials(if name.is_empty() { email } else { name }),
        color: poposta_core::display::avatar_color(email).to_string(),
        avatar: avatar_url(id),
    }
}

// Who has a profile picture (and its version, for cache-busting URLs). Kept
// in memory so building a Person never needs the database.
fn avatars() -> &'static std::sync::RwLock<std::collections::HashMap<Uuid, i64>> {
    static A: std::sync::OnceLock<std::sync::RwLock<std::collections::HashMap<Uuid, i64>>> = std::sync::OnceLock::new();
    A.get_or_init(Default::default)
}

pub fn avatar_url(id: Uuid) -> Option<String> {
    avatars().read().ok()?.get(&id).map(|v| format!("/api/v1/users/{id}/avatar?v={v}"))
}

pub fn set_avatar(id: Uuid, version: Option<i64>) {
    if let Ok(mut m) = avatars().write() {
        match version {
            Some(v) => m.insert(id, v),
            None => m.remove(&id),
        };
    }
}

pub async fn load_avatars(db: &PgPool) -> ApiResult<()> {
    let rows: Vec<(Uuid, i64)> = sqlx::query_as("SELECT id, avatar_version FROM users WHERE avatar IS NOT NULL").fetch_all(db).await?;
    for (id, v) in rows {
        set_avatar(id, Some(v));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Signed URLs. Mail HTML is shown in a sandboxed iframe with an opaque origin,
// so its image requests carry no session cookie; they carry a signature.
// ---------------------------------------------------------------------------

fn secret() -> &'static [u8; 32] {
    static S: OnceLock<[u8; 32]> = OnceLock::new();
    S.get_or_init(|| {
        let set = std::env::var("POPOSTA_URL_SECRET").ok().filter(|v| {
            let weak = weak_secret(v);
            if weak {
                tracing::warn!("POPOSTA_URL_SECRET is the example value or too short, so it is not used: links to attachments and images stop working at every restart. Set it to a long random value (openssl rand -hex 32).");
            }
            !weak
        });
        if let Some(v) = set {
            let d = Sha256::digest(v.as_bytes());
            let mut out = [0u8; 32];
            out.copy_from_slice(&d);
            out
        } else {
            use rand::RngCore;
            let mut out = [0u8; 32];
            rand::thread_rng().fill_bytes(&mut out);
            out
        }
    })
}

/// The placeholder from poposta.env.example, or something short enough to
/// guess: with a known secret anyone can sign attachment and image links.
fn weak_secret(v: &str) -> bool {
    let v = v.trim();
    v.len() < 16 || v.eq_ignore_ascii_case("CHANGE-ME")
}

type Hmac = hmac::Hmac<Sha256>;

fn mac(data: &str, expires: i64) -> Hmac {
    use hmac::Mac;
    let mut m = Hmac::new_from_slice(secret()).expect("any key length");
    m.update(data.as_bytes());
    m.update(b"|");
    m.update(&expires.to_be_bytes());
    m
}

/// HMAC-SHA256, first 16 bytes in hex. `data` starts with the link's
/// purpose ("att|", "img|"), so a signature for one kind of link is
/// worthless for another.
pub fn sign(data: &str, expires: i64) -> String {
    use hmac::Mac;
    mac(data, expires).finalize().into_bytes().iter().take(16).map(|b| format!("{b:02x}")).collect()
}

pub fn verify(data: &str, expires: i64, sig: &str) -> bool {
    use hmac::Mac;
    if expires <= chrono::Utc::now().timestamp() || sig.len() != 32 {
        return false;
    }
    let Some(bytes) = (0..16).map(|i| u8::from_str_radix(sig.get(i * 2..i * 2 + 2)?, 16).ok()).collect::<Option<Vec<u8>>>() else {
        return false;
    };
    // Constant-time comparison.
    mac(data, expires).verify_truncated_left(&bytes).is_ok()
}

pub fn signed_query(data: &str) -> String {
    let exp = chrono::Utc::now().timestamp() + 6 * 3600;
    format!("exp={exp}&sig={}", sign(data, exp))
}

#[cfg(test)]
mod tests {
    use super::weak_secret;

    #[test]
    fn the_example_secret_is_not_a_secret() {
        assert!(weak_secret("CHANGE-ME"));
        assert!(weak_secret(" change-me \n"));
        assert!(weak_secret("short"));
        assert!(!weak_secret("0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2e1f0"));
    }
}

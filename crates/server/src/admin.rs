//! Inbox and membership management, the audit log and the reconciler.

use crate::access::{self, InboxRow};
use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError};
use crate::AppState;
use axum::extract::{Path, Query, State};
use axum::Json;
use chrono::{DateTime, Utc};
use poposta_api_types::*;
use poposta_core::recipients;
use poposta_stalwart::Stalwart;
use serde::Deserialize;
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

/// Appends to the audit log. `detail` is stored as the reason.
pub async fn audit(
    db: &PgPool,
    principal: Option<Uuid>,
    inbox: Option<Uuid>,
    action: &str,
    thread_id: Option<&str>,
    detail: Option<&str>,
    via: &str,
) -> ApiResult<()> {
    sqlx::query("INSERT INTO audit_log (principal_id, inbox_id, action, thread_id, reason, via) VALUES ($1, $2, $3, $4, $5, $6)")
        .bind(principal)
        .bind(inbox)
        .bind(action)
        .bind(thread_id)
        .bind(detail)
        .bind(via)
        .execute(db)
        .await?;
    Ok(())
}

fn require_admin(user: &CurrentUser) -> ApiResult<()> {
    if user.is_admin {
        Ok(())
    } else {
        Err(AppError::Forbidden("PoPosta admin rights required".into()))
    }
}

/// A PoPosta admin, or a bot with one of these admin permissions.
pub(crate) fn require_scope(user: &CurrentUser, scopes: &[BotScope]) -> ApiResult<()> {
    if scopes.iter().any(|s| user.may(*s)) {
        Ok(())
    } else {
        let names = scopes.iter().map(|s| s.label()).collect::<Vec<_>>().join(" or ");
        Err(AppError::Forbidden(format!("PoPosta admin rights required ({names})")))
    }
}

/// Admins, or Managers of this inbox.
pub(crate) async fn require_manager(s: &AppState, user: &CurrentUser, inbox_ref: &str) -> ApiResult<InboxRow> {
    let inbox = access::inbox(&s.db, inbox_ref).await?;
    if user.may(BotScope::Mailboxes) {
        return Ok(inbox);
    }
    match access::role_in(&s.db, user.id, inbox.id).await? {
        Some(r) if r.can_manage_members() => Ok(inbox),
        _ => Err(AppError::Forbidden("Manager role required".into())),
    }
}

async fn members_of(db: &PgPool, inbox: Uuid) -> ApiResult<Vec<Member>> {
    // Last activity: a bot's last key use; a person's latest sign-in or session use.
    let rows: Vec<(Uuid, String, String, String, bool, Option<DateTime<Utc>>)> = sqlx::query_as(
        "SELECT u.id, u.name, u.email, m.role, u.kind = 'bot',
                CASE WHEN u.kind = 'bot' THEN (SELECT b.last_used_at FROM bots b WHERE b.id = u.id)
                     ELSE GREATEST(u.last_login, (SELECT max(s.last_seen_at) FROM sessions s WHERE s.user_id = u.id)) END
         FROM memberships m JOIN users u ON u.id = m.principal_id
         WHERE m.inbox_id = $1 ORDER BY lower(u.name)",
    )
    .bind(inbox)
    .fetch_all(db)
    .await?;
    let member = |(id, n, e, r, bot, last): (Uuid, String, String, String, bool, Option<DateTime<Utc>>)| Member {
        person: Some(access::person(id, &n, &e)),
        email: e,
        role: Role::parse(&r).unwrap_or(Role::Viewer),
        pending: false,
        bot,
        last_active: last.map(|t| t.timestamp_millis()),
    };
    let (bots, people): (Vec<_>, Vec<_>) = rows.into_iter().partition(|r| r.4);
    let mut out: Vec<Member> = people.into_iter().map(member).collect();
    let invites: Vec<(String, String)> =
        sqlx::query_as("SELECT email, role FROM invites WHERE inbox_id = $1 AND expires_at > now() ORDER BY email")
            .bind(inbox)
            .fetch_all(db)
            .await?;
    out.extend(invites.into_iter().map(|(e, r)| Member {
        person: None,
        email: e,
        role: Role::parse(&r).unwrap_or(Role::Viewer),
        pending: true,
        bot: false,
        last_active: None,
    }));
    // Bots go last, after people and pending invites.
    out.extend(bots.into_iter().map(member));
    Ok(out)
}

async fn admin_inbox(db: &PgPool, i: &InboxRow) -> ApiResult<AdminInbox> {
    Ok(AdminInbox {
        id: i.id.to_string(),
        slug: i.slug.clone(),
        address: i.address.clone(),
        display_name: i.display_name.clone(),
        domain: i.domain.clone(),
        aliases: access::alias_infos(db, i.id).await?,
        autolabel_mode: i.autolabel_mode.clone(),
        members: members_of(db, i.id).await?,
        icon: i.icon.clone(),
        signature: sqlx::query_as::<_, (String,)>("SELECT signature FROM inboxes WHERE id = $1").bind(i.id).fetch_one(db).await?.0,
    })
}

pub async fn overview(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<AdminOverview>> {
    // Admins see everything; Managers see the inboxes they manage.
    let inboxes = if user.may(BotScope::Mailboxes) {
        access::all_inboxes(&s.db).await?
    } else {
        access::my_inboxes(&s.db, user.id)
            .await?
            .into_iter()
            .filter(|(_, r)| r.can_manage_members())
            .map(|(i, _)| i)
            .collect()
    };
    if inboxes.is_empty() && !user.may(BotScope::Mailboxes) {
        return Err(AppError::Forbidden("Manager role or PoPosta admin rights required".into()));
    }
    let mut out = Vec::new();
    for i in &inboxes {
        out.push(admin_inbox(&s.db, i).await?);
    }
    let users: Vec<(Uuid, String, String)> = sqlx::query_as("SELECT id, name, email FROM users WHERE kind = 'person' ORDER BY lower(name)")
        .fetch_all(&s.db)
        .await?;
    let domains = if user.may(BotScope::Mailboxes) || user.may(BotScope::Domains) {
        s.st.domains().await?.into_iter().map(|(_, n)| n).collect()
    } else {
        vec![]
    };
    Ok(Json(AdminOverview {
        inboxes: out,
        users: users.into_iter().map(|(i, n, e)| access::person(i, &n, &e)).collect(),
        domains,
    }))
}

/// Members of an inbox for pickers (assignee, invite). Any member may read it.
pub async fn inbox_members(State(s): State<AppState>, user: CurrentUser, Path(inbox_ref): Path<String>) -> ApiResult<Json<Vec<Member>>> {
    let (inbox, _) = access::require(&s.db, &user, &inbox_ref, Role::Viewer).await?;
    Ok(Json(members_of(&s.db, inbox.id).await?))
}

/// Creates the Stalwart group, adds the service account and writes the row.
pub async fn provision_inbox(db: &PgPool, st: &Stalwart, req: &CreateInboxRequest, actor: Option<Uuid>) -> ApiResult<InboxRow> {
    let local = req.local_part.trim().to_lowercase();
    let domain = req.domain.trim().to_lowercase();
    if local.is_empty() || !local.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_') {
        return Err(AppError::BadRequest("Use letters, digits, '.', '-' or '_' for the address".into()));
    }
    let address = format!("{local}@{domain}");
    if !recipients::valid(&address) {
        return Err(AppError::BadRequest("That is not a valid address".into()));
    }
    let taken: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM inboxes WHERE address = $1").bind(&address).fetch_optional(db).await?;
    if taken.is_some() {
        return Err(AppError::Conflict("An inbox with that address already exists".into()));
    }
    // The short name in mail URLs (/i/info/...): the local part, or with the
    // domain when another domain already has that local part (info-example-com).
    let slug = unique_slug(db, &local, &domain).await?;
    let display = if req.display_name.trim().is_empty() { local.clone() } else { req.display_name.trim().to_string() };
    let existing = st.groups().await?.into_iter().find(|g| g.email.eq_ignore_ascii_case(&address));
    let principal = match existing {
        Some(g) => g.id,
        None => st.create_group(&local, &domain, &display).await?,
    };
    st.ensure_service_member(std::slice::from_ref(&principal)).await?;
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO inboxes (id, slug, address, display_name, domain, stalwart_principal_id) VALUES ($1,$2,$3,$4,$5,$6)")
        .bind(id)
        .bind(&slug)
        .bind(&address)
        .bind(&display)
        .bind(&domain)
        .bind(&principal)
        .execute(db)
        .await?;
    // Every new mailbox starts with a signature (also when made over MCP or
    // the command line); Managers change it on the mailbox's page.
    let signature = if req.signature_body.trim().is_empty() { DEFAULT_SIGNATURE } else { req.signature_body.trim() };
    sqlx::query("UPDATE inboxes SET signature = $2 WHERE id = $1").bind(id).bind(signature).execute(db).await?;
    audit(db, actor, Some(id), "inbox.created", None, Some(&address), "web").await?;
    access::inbox(db, &id.to_string()).await
}

/// A free slug: "info", else "info-example-com", else "info-example-com-2"...
async fn unique_slug(db: &PgPool, local: &str, domain: &str) -> ApiResult<String> {
    let with_domain = format!("{local}-{}", domain.replace('.', "-"));
    let mut candidates = vec![local.to_string(), with_domain.clone()];
    candidates.extend((2..100).map(|n| format!("{with_domain}-{n}")));
    for c in candidates {
        let used: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM inboxes WHERE slug = $1").bind(&c).fetch_optional(db).await?;
        if used.is_none() {
            return Ok(c);
        }
    }
    Err(AppError::Conflict("Too many mailboxes with this name".into()))
}

/// The signature a new mailbox starts with.
pub const DEFAULT_SIGNATURE: &str = "Best regards,\n{{name}}\n{{inbox}}";

pub async fn create_inbox(State(s): State<AppState>, user: CurrentUser, Json(req): Json<CreateInboxRequest>) -> ApiResult<Json<AdminInbox>> {
    require_scope(&user, &[BotScope::Mailboxes])?;
    let inbox = provision_inbox(&s.db, &s.st, &req, Some(user.id)).await?;
    // The creator manages it until they hand it over.
    sqlx::query("INSERT INTO memberships (principal_id, inbox_id, role) VALUES ($1, $2, 'manager') ON CONFLICT DO NOTHING")
        .bind(user.id)
        .bind(inbox.id)
        .execute(&s.db)
        .await?;
    // The group's JMAP account appears in the service session shortly after.
    for _ in 0..10 {
        crate::mailindex::resolve_accounts(&s).await?;
        let fresh = access::inbox(&s.db, &inbox.id.to_string()).await?;
        if fresh.stalwart_account_id.is_some() {
            crate::mailindex::sync_inbox(&s, &fresh).await?;
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    s.hub.to_user(user.id, ServerMsg::MembershipChanged).await;
    Ok(Json(admin_inbox(&s.db, &inbox).await?))
}

/// `poposta-server create-mailbox <address> [--name "Display name"] [--manager <email>]`
///
/// Creates a mailbox from the command line (for example before anyone can
/// sign in). The manager becomes a Manager at once if they have signed in
/// before, otherwise they get an invitation that applies on first sign-in.
pub async fn create_mailbox_cli(db: &PgPool, st: &Stalwart, args: &[String]) -> anyhow::Result<()> {
    const USAGE: &str = "usage: poposta-server create-mailbox <address> [--name \"Display name\"] [--manager <email>]";
    let mut address = None;
    let (mut name, mut manager) = (String::new(), None::<String>);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--name" => name = it.next().ok_or_else(|| anyhow::anyhow!(USAGE))?.clone(),
            "--manager" => manager = Some(it.next().ok_or_else(|| anyhow::anyhow!(USAGE))?.trim().to_lowercase()),
            _ if address.is_none() && !a.starts_with("--") => address = Some(a.clone()),
            _ => anyhow::bail!(USAGE),
        }
    }
    let address = address.ok_or_else(|| anyhow::anyhow!(USAGE))?;
    let (local, domain) = address.split_once('@').ok_or_else(|| anyhow::anyhow!("{address} is not an email address"))?;
    // Safe to run again: an existing mailbox is left as it is (the manager is still added).
    let existing: Option<(Uuid, String)> =
        sqlx::query_as("SELECT id, address FROM inboxes WHERE lower(address) = lower($1)").bind(address.trim()).fetch_optional(db).await?;
    let inbox_id = match existing {
        Some((id, addr)) => {
            println!("{addr} already exists; left unchanged");
            id
        }
        None => {
            if !st.domains().await?.iter().any(|(_, n)| n.eq_ignore_ascii_case(domain)) {
                anyhow::bail!("{domain} is not a mail domain in Stalwart yet; add it under Admin → Mailboxes first");
            }
            let req = CreateInboxRequest {
                local_part: local.to_string(),
                domain: domain.to_string(),
                display_name: name,
                signature_name: String::new(),
                signature_body: String::new(),
            };
            let inbox = provision_inbox(db, st, &req, None).await.map_err(|e| anyhow::anyhow!("{e:?}"))?;
            println!("created {} ({})", inbox.address, inbox.display_name);
            inbox.id
        }
    };
    if let Some(email) = manager {
        let uid: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM users WHERE lower(email) = $1 AND kind = 'person'")
            .bind(&email)
            .fetch_optional(db)
            .await?;
        match uid {
            Some((uid,)) => {
                sqlx::query("INSERT INTO memberships (principal_id, inbox_id, role) VALUES ($1, $2, 'manager') ON CONFLICT DO NOTHING")
                    .bind(uid)
                    .bind(inbox_id)
                    .execute(db)
                    .await?;
                println!("{email} is its Manager");
            }
            None => {
                sqlx::query(
                    "INSERT INTO invites (email, inbox_id, role, invited_by, expires_at) VALUES ($1, $2, 'manager', NULL, now() + interval '30 days')
                     ON CONFLICT (email, inbox_id) DO UPDATE SET role = 'manager', expires_at = now() + interval '30 days'",
                )
                .bind(&email)
                .bind(inbox_id)
                .execute(db)
                .await?;
                println!("{email} is invited as Manager (applies on first sign-in)");
            }
        }
    }
    Ok(())
}

pub async fn update_inbox(
    State(s): State<AppState>,
    user: CurrentUser,
    Path(inbox_ref): Path<String>,
    Json(req): Json<InboxSettingsRequest>,
) -> ApiResult<Json<AdminInbox>> {
    let inbox = require_manager(&s, &user, &inbox_ref).await?;
    let mode = match req.autolabel_mode.as_str() {
        "create" => "create",
        _ => "existing",
    };
    sqlx::query("UPDATE inboxes SET display_name = $2, autolabel_mode = $3 WHERE id = $1")
        .bind(inbox.id)
        .bind(req.display_name.trim())
        .bind(mode)
        .execute(&s.db)
        .await?;
    audit(&s.db, Some(user.id), Some(inbox.id), "inbox.updated", None, Some(mode), "web").await?;
    let inbox = access::inbox(&s.db, &inbox.id.to_string()).await?;
    Ok(Json(admin_inbox(&s.db, &inbox).await?))
}

#[derive(Deserialize, Default)]
pub struct DeleteInboxQuery {
    /// Leave the Stalwart group and its mail in place; only remove the inbox from PoPosta.
    /// Creating the same address again later picks the group up again.
    #[serde(default)]
    pub keep_stalwart: bool,
}

pub async fn delete_inbox(
    State(s): State<AppState>,
    user: CurrentUser,
    Path(inbox_ref): Path<String>,
    Query(q): Query<DeleteInboxQuery>,
) -> ApiResult<Json<ActionResult>> {
    require_scope(&user, &[BotScope::Mailboxes])?;
    let inbox = access::inbox(&s.db, &inbox_ref).await?;
    let members: Vec<(Uuid,)> = sqlx::query_as("SELECT principal_id FROM memberships WHERE inbox_id = $1")
        .bind(inbox.id)
        .fetch_all(&s.db)
        .await?;
    clear_catch_alls(&s, &user, &inbox.address).await;
    if !q.keep_stalwart {
        st_delete(&s.st, &inbox.stalwart_principal_id).await;
    }
    sqlx::query("DELETE FROM inboxes WHERE id = $1").bind(inbox.id).execute(&s.db).await?;
    let detail = if q.keep_stalwart { format!("{} (kept in Stalwart)", inbox.address) } else { inbox.address.clone() };
    audit(&s.db, Some(user.id), None, "inbox.deleted", None, Some(&detail), "web").await?;
    for (m,) in members {
        s.hub.to_user(m, ServerMsg::MembershipChanged).await;
    }
    let message = if q.keep_stalwart {
        format!("{} removed from PoPosta; its mail stays in Stalwart", inbox.address)
    } else {
        format!("{} deleted", inbox.address)
    };
    Ok(Json(ActionResult { undo_token: None, message }))
}

async fn st_delete(st: &Stalwart, principal: &str) {
    if let Err(e) = st.delete_group(principal).await {
        tracing::warn!(error = %e, "could not delete Stalwart group");
    }
}

/// Adds an existing user as a member, or records an invite that becomes a
/// membership on that person's first sign-in. True for an invite (someone
/// who has never signed in), who should get the invitation email.
async fn invite_one(s: &AppState, by: &CurrentUser, inbox: &InboxRow, raw: &str, role: Role) -> ApiResult<bool> {
    let email = raw.trim().to_lowercase();
    if email.is_empty() {
        return Ok(false);
    }
    if !recipients::valid(&email) {
        return Err(AppError::BadRequest(format!("{email} is not a valid address")));
    }
    let existing: Option<(Uuid, bool)> =
        sqlx::query_as("SELECT id, kind = 'bot' FROM users WHERE lower(email) = $1").bind(&email).fetch_optional(&s.db).await?;
    let invited = match existing {
        Some((_, true)) => return Err(crate::bots::managed_elsewhere()),
        Some((uid, false)) => {
            sqlx::query(
                "INSERT INTO memberships (principal_id, inbox_id, role) VALUES ($1, $2, $3)
                 ON CONFLICT (principal_id, inbox_id) DO UPDATE SET role = $3",
            )
            .bind(uid)
            .bind(inbox.id)
            .bind(role.as_str())
            .execute(&s.db)
            .await?;
            s.hub.to_user(uid, ServerMsg::MembershipChanged).await;
            false
        }
        None => {
            sqlx::query(
                "INSERT INTO invites (email, inbox_id, role, invited_by, expires_at) VALUES ($1, $2, $3, $4, now() + interval '30 days')
                 ON CONFLICT (email, inbox_id) DO UPDATE SET role = $3, expires_at = now() + interval '30 days'",
            )
            .bind(&email)
            .bind(inbox.id)
            .bind(role.as_str())
            .bind(by.id)
            .execute(&s.db)
            .await?;
            true
        }
    };
    audit(&s.db, Some(by.id), Some(inbox.id), "member.invited", None, Some(&format!("{email} as {}", role.as_str())), "web").await?;
    Ok(invited)
}

pub async fn invite(State(s): State<AppState>, user: CurrentUser, Path(inbox_ref): Path<String>, Json(req): Json<InviteRequest>) -> ApiResult<Json<AdminInbox>> {
    let inbox = require_manager(&s, &user, &inbox_ref).await?;
    let mut new = Vec::new();
    for raw in &req.emails {
        if invite_one(&s, &user, &inbox, raw, req.role).await? {
            new.push(raw.trim().to_lowercase());
        }
    }
    // Failures are logged and audited; the invites stand either way.
    for email in new {
        crate::invitemail::try_send(&s, &user, &inbox, &email, &[(inbox.clone(), req.role)]).await;
    }
    Ok(Json(admin_inbox(&s.db, &inbox).await?))
}

/// Admin "Invite person": one email, any number of mailboxes, a role each.
pub async fn admin_invite(State(s): State<AppState>, user: CurrentUser, Json(req): Json<AdminInviteRequest>) -> ApiResult<Json<ActionResult>> {
    require_scope(&user, &[BotScope::People])?;
    if req.mailboxes.is_empty() {
        return Err(AppError::BadRequest("Pick at least one mailbox".into()));
    }
    let email = req.email.trim().to_lowercase();
    if !recipients::valid(&email) {
        return Err(AppError::BadRequest(format!("{email} is not a valid address")));
    }
    let mut invited = Vec::new();
    for m in &req.mailboxes {
        let inbox = access::inbox(&s.db, &m.inbox_id).await?;
        if invite_one(&s, &user, &inbox, &email, m.role).await? {
            invited.push((inbox, m.role));
        }
    }
    let n = req.mailboxes.len();
    let mut message = format!("{email} added to {n} mailbox{}", if n == 1 { "" } else { "es" });
    // One email for all mailboxes, from the first one that can send.
    if let Some((from, _)) = invited.iter().find(|(i, _)| i.stalwart_account_id.is_some()) {
        match crate::invitemail::try_send(&s, &user, from, &email, &invited).await {
            None => message.push_str("; invitation email sent"),
            Some(note) => message = format!("{message}, but {note}"),
        }
    }
    Ok(Json(ActionResult { undo_token: None, message }))
}

/// Mailbox icon: a small square image the browser already cropped/resized.
pub async fn set_icon(State(s): State<AppState>, user: CurrentUser, Path(inbox_ref): Path<String>, Json(req): Json<IconRequest>) -> ApiResult<Json<AdminInbox>> {
    require_scope(&user, &[BotScope::Mailboxes])?;
    let inbox = access::inbox(&s.db, &inbox_ref).await?;
    if let Some(url) = &req.data_url {
        let ok_type = ["data:image/png;base64,", "data:image/jpeg;base64,", "data:image/webp;base64,"].iter().any(|p| url.starts_with(p));
        if !ok_type || url.len() > 300_000 {
            return Err(AppError::BadRequest("Use a PNG, JPEG or WebP image".into()));
        }
    }
    sqlx::query("UPDATE inboxes SET icon = $2 WHERE id = $1").bind(inbox.id).bind(&req.data_url).execute(&s.db).await?;
    audit(&s.db, Some(user.id), Some(inbox.id), "inbox.icon_changed", None, None, "web").await?;
    let inbox = access::inbox(&s.db, &inbox.id.to_string()).await?;
    Ok(Json(admin_inbox(&s.db, &inbox).await?))
}

// ---------------------------------------------------------------------------
// Domains (Stalwart x:Domain)
// ---------------------------------------------------------------------------

pub async fn domains(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<Vec<DomainInfo>>> {
    require_scope(&user, &[BotScope::Domains, BotScope::Mailboxes])?;
    let mut addresses: Vec<String> = sqlx::query_as::<_, (String,)>("SELECT address FROM inboxes UNION SELECT address FROM inbox_aliases")
        .fetch_all(&s.db)
        .await?
        .into_iter()
        .map(|(a,)| a)
        .collect();
    addresses.sort();
    Ok(Json(
        s.st.domain_details()
            .await?
            .into_iter()
            .map(|d| DomainInfo {
                addresses: addresses.iter().filter(|a| a.ends_with(&format!("@{}", d.name))).cloned().collect(),
                id: d.id,
                name: d.name,
                enabled: d.enabled,
                sub_addressing: d.sub_addressing,
                dns_zone: d.dns_zone,
                catch_all: d.catch_all,
            })
            .collect(),
    ))
}

pub async fn add_domain(State(s): State<AppState>, user: CurrentUser, Json(req): Json<DomainRequest>) -> ApiResult<Json<ActionResult>> {
    require_scope(&user, &[BotScope::Domains])?;
    let name = req.name.trim().trim_end_matches('.').to_lowercase();
    let valid = name.contains('.')
        && name.len() <= 253
        && name.split('.').all(|l| !l.is_empty() && l.len() <= 63 && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && !l.starts_with('-'));
    if !valid {
        return Err(AppError::BadRequest("Enter a domain name such as example.com".into()));
    }
    if s.st.domains().await?.iter().any(|(_, n)| n.eq_ignore_ascii_case(&name)) {
        return Err(AppError::Conflict("That domain already exists".into()));
    }
    s.st.create_domain(&name).await?;
    audit(&s.db, Some(user.id), None, "domain.added", None, Some(&name), "web").await?;
    Ok(Json(ActionResult { undo_token: None, message: format!("{name} added. Publish its DNS records next.") }))
}

/// PUT /api/v1/admin/domains/{name}/catch-all — mail to addresses that don't
/// exist on the domain goes to one mailbox, or bounces again.
pub async fn set_catch_all(
    State(s): State<AppState>,
    user: CurrentUser,
    Path(name): Path<String>,
    Json(req): Json<CatchAllRequest>,
) -> ApiResult<Json<ActionResult>> {
    require_scope(&user, &[BotScope::Domains])?;
    let name = name.trim().to_lowercase();
    let domain = s
        .st
        .domain_details()
        .await?
        .into_iter()
        .find(|d| d.name.eq_ignore_ascii_case(&name))
        .ok_or_else(|| AppError::NotFound(format!("No mail domain {name}")))?;
    let target = match req.mailbox.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
        Some(m) => Some(access::inbox(&s.db, m).await.map_err(|_| AppError::BadRequest(format!("No mailbox {m}")))?.address),
        None => None,
    };
    s.st.set_catch_all(&domain.id, target.as_deref()).await?;
    let detail = format!("{name}: {}", target.as_deref().unwrap_or("off"));
    audit(&s.db, Some(user.id), None, "domain.catch_all", None, Some(&detail), "web").await?;
    let message = match &target {
        Some(a) => format!("Mail to any other address @{name} now goes to {a}"),
        None => format!("Catch-all turned off: mail to unknown addresses @{name} bounces"),
    };
    Ok(Json(ActionResult { undo_token: None, message }))
}

/// Turns off every catch-all that delivers to `address`, so a deleted
/// mailbox doesn't keep receiving mail nobody sees.
async fn clear_catch_alls(s: &AppState, user: &CurrentUser, address: &str) {
    let domains = match s.st.domain_details().await {
        Ok(d) => d,
        Err(e) => return tracing::warn!(error = %e, "could not check catch-all addresses"),
    };
    for d in domains.iter().filter(|d| d.catch_all.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(address))) {
        match s.st.set_catch_all(&d.id, None).await {
            Ok(()) => {
                let _ = audit(&s.db, Some(user.id), None, "domain.catch_all", None, Some(&format!("{}: off ({address} deleted)", d.name)), "web").await;
            }
            Err(e) => tracing::warn!(domain = %d.name, error = %e, "could not turn off the catch-all of a deleted mailbox"),
        }
    }
}

pub async fn delete_domain(State(s): State<AppState>, user: CurrentUser, Path(name): Path<String>) -> ApiResult<Json<ActionResult>> {
    require_scope(&user, &[BotScope::Domains])?;
    let name = name.to_lowercase();
    let (used,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM (SELECT address FROM inboxes UNION SELECT address FROM inbox_aliases) a WHERE address LIKE '%@' || $1",
    )
    .bind(&name)
    .fetch_one(&s.db)
    .await?;
    if used > 0 {
        return Err(AppError::Conflict("Remove the mailboxes and aliases on this domain first".into()));
    }
    let id = s.st.domain_id(&name).await?;
    s.st.delete_domain(&id).await?;
    audit(&s.db, Some(user.id), None, "domain.deleted", None, Some(&name), "web").await?;
    Ok(Json(ActionResult { undo_token: None, message: format!("{name} removed") }))
}

pub async fn change_role(State(s): State<AppState>, user: CurrentUser, Path(inbox_ref): Path<String>, Json(req): Json<RoleChange>) -> ApiResult<Json<AdminInbox>> {
    let inbox = require_manager(&s, &user, &inbox_ref).await?;
    let email = req.email.trim().to_lowercase();
    let uid: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM users WHERE lower(email) = $1").bind(&email).fetch_optional(&s.db).await?;
    if let Some((id,)) = uid {
        if crate::bots::is_bot(&s.db, id).await? {
            return Err(crate::bots::managed_elsewhere());
        }
    }
    match (req.role, uid) {
        (Some(role), Some((uid,))) => {
            sqlx::query("UPDATE memberships SET role = $3 WHERE principal_id = $1 AND inbox_id = $2")
                .bind(uid)
                .bind(inbox.id)
                .bind(role.as_str())
                .execute(&s.db)
                .await?;
            s.hub.to_user(uid, ServerMsg::MembershipChanged).await;
        }
        (Some(role), None) => {
            sqlx::query("UPDATE invites SET role = $3 WHERE email = $1 AND inbox_id = $2")
                .bind(&email)
                .bind(inbox.id)
                .bind(role.as_str())
                .execute(&s.db)
                .await?;
        }
        (None, uid) => {
            // Removal takes effect immediately: the next request and the live socket lose access.
            if let Some((uid,)) = uid {
                sqlx::query("DELETE FROM memberships WHERE principal_id = $1 AND inbox_id = $2")
                    .bind(uid)
                    .bind(inbox.id)
                    .execute(&s.db)
                    .await?;
                sqlx::query("DELETE FROM user_signatures WHERE user_id = $1 AND inbox_id = $2")
                    .bind(uid)
                    .bind(inbox.id)
                    .execute(&s.db)
                    .await?;
                s.hub.to_user(uid, ServerMsg::MembershipChanged).await;
            }
            sqlx::query("DELETE FROM invites WHERE email = $1 AND inbox_id = $2").bind(&email).bind(inbox.id).execute(&s.db).await?;
        }
    }
    let what = req.role.map(|r| r.as_str()).unwrap_or("removed");
    audit(&s.db, Some(user.id), Some(inbox.id), "member.role_changed", None, Some(&format!("{email}: {what}")), "web").await?;
    Ok(Json(admin_inbox(&s.db, &inbox).await?))
}

pub async fn add_alias(State(s): State<AppState>, user: CurrentUser, Path(inbox_ref): Path<String>, Json(req): Json<AliasRequest>) -> ApiResult<Json<AdminInbox>> {
    require_scope(&user, &[BotScope::Mailboxes])?;
    let inbox = access::inbox(&s.db, &inbox_ref).await?;
    // Aliases live on the mailbox's own domain: "gabor" means gabor@<domain>.
    let given = req.address.trim().to_lowercase();
    let domain = inbox.address.rsplit_once('@').map(|(_, d)| d.to_string()).unwrap_or_else(|| inbox.domain.clone());
    let address = if given.contains('@') { given } else { format!("{given}@{domain}") };
    if !recipients::valid(&address) || address.split('@').next().is_some_and(|l| l.contains(char::is_whitespace)) {
        return Err(AppError::BadRequest("That is not a valid address".into()));
    }
    if !address.ends_with(&format!("@{domain}")) {
        return Err(AppError::BadRequest(format!("Aliases must be on the mailbox's domain, {domain}")));
    }
    let mut aliases = access::aliases(&s.db, inbox.id).await?;
    if aliases.contains(&address) || address == inbox.address {
        return Err(AppError::Conflict("Alias already exists".into()));
    }
    aliases.push(address.clone());
    s.st.set_group_aliases(&inbox.stalwart_principal_id, &aliases).await?;
    let name = req.display_name.as_deref().map(str::trim).filter(|n| !n.is_empty());
    sqlx::query("INSERT INTO inbox_aliases (inbox_id, address, display_name) VALUES ($1, $2, $3)")
        .bind(inbox.id)
        .bind(&address)
        .bind(name)
        .execute(&s.db)
        .await?;
    audit(&s.db, Some(user.id), Some(inbox.id), "alias.added", None, Some(&address), "web").await?;
    Ok(Json(admin_inbox(&s.db, &inbox).await?))
}

pub async fn remove_alias(State(s): State<AppState>, user: CurrentUser, Path((inbox_ref, address)): Path<(String, String)>) -> ApiResult<Json<AdminInbox>> {
    require_scope(&user, &[BotScope::Mailboxes])?;
    let inbox = access::inbox(&s.db, &inbox_ref).await?;
    let address = address.to_lowercase();
    let aliases: Vec<String> = access::aliases(&s.db, inbox.id).await?.into_iter().filter(|a| *a != address).collect();
    s.st.set_group_aliases(&inbox.stalwart_principal_id, &aliases).await?;
    sqlx::query("DELETE FROM inbox_aliases WHERE inbox_id = $1 AND address = $2").bind(inbox.id).bind(&address).execute(&s.db).await?;
    audit(&s.db, Some(user.id), Some(inbox.id), "alias.removed", None, Some(&address), "web").await?;
    Ok(Json(admin_inbox(&s.db, &inbox).await?))
}

#[derive(Deserialize)]
pub struct AuditQuery {
    inbox: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

pub async fn audit_log(s: &AppState, user: &CurrentUser, q: &AuditQuery) -> ApiResult<AuditPage> {
    let inbox = match &q.inbox {
        Some(r) if !r.is_empty() => Some(require_manager(s, user, r).await?.id),
        _ => {
            require_scope(user, &[BotScope::Audit])?;
            None
        }
    };
    let rows: Vec<(DateTime<Utc>, Option<String>, Option<String>, String, Option<String>, Option<String>, String)> = sqlx::query_as(
        "SELECT a.at, u.name, i.address, a.action, a.thread_id, a.reason, a.via FROM audit_log a
         LEFT JOIN users u ON u.id = a.principal_id LEFT JOIN inboxes i ON i.id = a.inbox_id
         WHERE ($1::uuid IS NULL OR a.inbox_id = $1) ORDER BY a.id DESC LIMIT $2 OFFSET $3",
    )
    .bind(inbox)
    .bind(q.limit.unwrap_or(100).clamp(1, 500))
    .bind(q.offset.unwrap_or(0).max(0))
    .fetch_all(&s.db)
    .await?;
    let (total,): (i64,) = sqlx::query_as("SELECT count(*) FROM audit_log WHERE ($1::uuid IS NULL OR inbox_id = $1)")
        .bind(inbox)
        .fetch_one(&s.db)
        .await?;
    Ok(AuditPage {
        entries: rows
            .into_iter()
            .map(|(at, actor, inbox, action, thread_id, detail, via)| AuditEntry { at: at.timestamp_millis(), actor, inbox, action, thread_id, detail, via })
            .collect(),
        total,
        offset: q.offset.unwrap_or(0).max(0),
    })
}

pub async fn audit_handler(State(s): State<AppState>, user: CurrentUser, Query(q): Query<AuditQuery>) -> ApiResult<Json<AuditPage>> {
    Ok(Json(audit_log(&s, &user, &q).await?))
}

/// GET /api/v1/admin/audit/size — how big the audit log is and how fast it
/// grows (entries of the last 30 days, or since the first one).
pub async fn audit_size(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<AuditSize>> {
    require_scope(&user, &[BotScope::Audit])?;
    let (entries, bytes, since, recent, avg_row): (i64, i64, Option<DateTime<Utc>>, i64, Option<f64>) = sqlx::query_as(
        "SELECT count(*), pg_total_relation_size('audit_log'), min(at),
                count(*) FILTER (WHERE at > now() - interval '30 days'),
                (SELECT avg(pg_column_size(a.*))::float8 FROM (SELECT * FROM audit_log ORDER BY id DESC LIMIT 1000) a)
         FROM audit_log",
    )
    .fetch_one(&s.db)
    .await?;
    let days = since.map(|t| ((Utc::now() - t).num_seconds() as f64 / 86_400.0).clamp(1.0, 30.0)).unwrap_or(1.0);
    let per_day = recent as f64 / days;
    // A new entry costs its row plus the row header and two index entries;
    // the table's own size is mostly empty pages while it is small.
    let per_entry = (avg_row.unwrap_or(100.0) + 110.0) * 1.15;
    Ok(Json(AuditSize {
        entries,
        bytes,
        since: since.map(|t| t.timestamp_millis()),
        per_day,
        yearly_bytes: (per_day * 365.0 * per_entry) as i64,
    }))
}

/// Every few minutes: Stalwart groups vs Postgres. Repairs service-account
/// membership and aliases; reports inboxes whose group has disappeared.
pub fn spawn_reconciler(s: AppState) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(20)).await;
        loop {
            if let Err(e) = reconcile(&s).await {
                tracing::warn!(error = %e, "reconcile failed");
            }
            tokio::time::sleep(Duration::from_secs(300)).await;
        }
    });
}

async fn reconcile(s: &AppState) -> ApiResult<()> {
    let groups = s.st.groups().await?;
    let inboxes = access::all_inboxes(&s.db).await?;
    let mut ids = Vec::new();
    for inbox in &inboxes {
        match groups.iter().find(|g| g.id == inbox.stalwart_principal_id) {
            None => tracing::error!(inbox = %inbox.address, "Stalwart group missing for inbox"),
            Some(g) => {
                ids.push(g.id.clone());
                let mut want = access::aliases(&s.db, inbox.id).await?;
                let mut have = g.aliases.clone();
                want.sort();
                have.sort();
                if want != have {
                    tracing::info!(inbox = %inbox.address, "repairing alias drift");
                    s.st.set_group_aliases(&g.id, &want).await?;
                }
            }
        }
    }
    if s.st.ensure_service_member(&ids).await? {
        tracing::info!("repaired service-account group membership");
        crate::mailindex::resolve_accounts(s).await?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Users and system (mail-admins only)
// ---------------------------------------------------------------------------

/// Everyone who has signed in, plus invitations nobody has signed in for yet.
async fn load_users(db: &PgPool) -> ApiResult<Vec<AdminUser>> {
    let rows: Vec<(Uuid, String, String, bool, Option<DateTime<Utc>>, i64)> = sqlx::query_as(
        "SELECT u.id, u.name, u.email, u.is_admin, u.last_login,
                (SELECT count(*) FROM sessions s WHERE s.user_id = u.id AND s.expires_at > now())
         FROM users u WHERE u.kind = 'person'",
    )
    .fetch_all(db)
    .await?;
    let ms: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        "SELECT m.principal_id, i.slug, i.display_name, m.role FROM memberships m JOIN inboxes i ON i.id = m.inbox_id ORDER BY i.display_name",
    )
    .fetch_all(db)
    .await?;
    let invites: Vec<(String, String, String, String, DateTime<Utc>)> = sqlx::query_as(
        "SELECT lower(v.email), i.slug, i.display_name, v.role, v.expires_at FROM invites v JOIN inboxes i ON i.id = v.inbox_id
         WHERE NOT EXISTS (SELECT 1 FROM users u WHERE lower(u.email) = lower(v.email))
         ORDER BY i.display_name",
    )
    .fetch_all(db)
    .await?;
    let membership = |slug: &str, name: &str, role: &str| UserMembership {
        inbox_slug: slug.to_string(),
        inbox_name: name.to_string(),
        role: Role::parse(role).unwrap_or(Role::Viewer),
    };
    let mut out: Vec<AdminUser> = rows
        .into_iter()
        .map(|(id, name, email, is_admin, last, sessions)| AdminUser {
            person: access::person(id, &name, &email),
            is_admin,
            last_login: last.map(|t| t.timestamp_millis()),
            sessions,
            memberships: ms.iter().filter(|m| m.0 == id).map(|m| membership(&m.1, &m.2, &m.3)).collect(),
            pending: false,
            invite_expires: None,
        })
        .collect();
    for (email, slug, inbox_name, role, expires) in &invites {
        let m = membership(slug, inbox_name, role);
        match out.iter_mut().find(|u| u.pending && u.person.email == *email) {
            Some(u) => {
                u.memberships.push(m);
                u.invite_expires = u.invite_expires.max(Some(expires.timestamp_millis()));
            }
            None => {
                let mut person = access::person(Uuid::nil(), email, email);
                person.id = String::new();
                out.push(AdminUser {
                    person,
                    is_admin: false,
                    last_login: None,
                    sessions: 0,
                    memberships: vec![m],
                    pending: true,
                    invite_expires: Some(expires.timestamp_millis()),
                });
            }
        }
    }
    out.sort_by_key(|u| u.person.name.to_lowercase());
    Ok(out)
}

pub async fn users(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<Vec<AdminUser>>> {
    require_scope(&user, &[BotScope::People, BotScope::Mailboxes])?;
    Ok(Json(load_users(&s.db).await?))
}

fn user_id(raw: &str) -> ApiResult<Uuid> {
    Uuid::parse_str(raw).map_err(|_| AppError::NotFound("User not found".into()))
}

/// One person with their browser sessions.
pub async fn user_detail(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<AdminUserDetail>> {
    require_scope(&user, &[BotScope::People])?;
    let id = user_id(&id)?;
    let found = load_users(&s.db)
        .await?
        .into_iter()
        .find(|u| !u.pending && u.person.id == id.to_string())
        .ok_or_else(|| AppError::NotFound("User not found".into()))?;
    let rows: Vec<(String, Option<String>, Option<String>, DateTime<Utc>, DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
        "SELECT id, user_agent, ip, created_at, last_seen_at, expires_at FROM sessions
         WHERE user_id = $1 AND expires_at > now() ORDER BY last_seen_at DESC",
    )
    .bind(id)
    .fetch_all(&s.db)
    .await?;
    let sessions = rows
        .into_iter()
        .map(|(sid, ua, ip, created, seen, expires)| SessionInfo {
            current: sid == user.session_id,
            id: sid,
            browser: poposta_core::useragent::describe(ua.as_deref().unwrap_or("")),
            user_agent: ua,
            ip,
            created_at: created.timestamp_millis(),
            last_seen: seen.timestamp_millis(),
            expires_at: expires.timestamp_millis(),
        })
        .collect();
    Ok(Json(AdminUserDetail { user: found, sessions }))
}

/// Removes a person from PoPosta: memberships, sessions, read state and
/// their own drafts go with them. Signing in again later only brings them
/// back as a new person without mailboxes.
pub async fn delete_user(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<ActionResult>> {
    require_scope(&user, &[BotScope::People])?;
    let id = user_id(&id)?;
    if id == user.id {
        return Err(AppError::Conflict("You can't delete your own account. Ask another PoPosta admin.".into()));
    }
    let (email, is_admin, kind): (String, bool, String) = sqlx::query_as("SELECT email, is_admin, kind FROM users WHERE id = $1")
        .bind(id)
        .fetch_optional(&s.db)
        .await?
        .ok_or_else(|| AppError::NotFound("User not found".into()))?;
    // Bots and their keys are an admin's to manage (Admin → Bots and API
    // keys): the people permission must not reach an admin key through here.
    if kind != "person" {
        require_admin(&user)?;
    }
    if is_admin {
        let (others,): (i64,) = sqlx::query_as(&format!("SELECT count(*) FROM users WHERE {} AND id <> $1", crate::firstadmin::REAL_ADMIN)).bind(id).fetch_one(&s.db).await?;
        if others == 0 {
            return Err(AppError::Conflict("The last PoPosta admin can't be deleted".into()));
        }
    }
    let mut tx = s.db.begin().await?;
    sqlx::query("DELETE FROM invites WHERE lower(email) = lower($1)").bind(&email).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM users WHERE id = $1").bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    audit(&s.db, Some(user.id), None, "user.deleted", None, Some(&email), "web").await?;
    s.hub.to_user(id, ServerMsg::MembershipChanged).await;
    Ok(Json(ActionResult { undo_token: None, message: format!("{email} deleted") }))
}

/// Ends one browser session of a person.
pub async fn sign_out_session(
    State(s): State<AppState>,
    user: CurrentUser,
    Path((id, session)): Path<(String, String)>,
) -> ApiResult<Json<ActionResult>> {
    require_scope(&user, &[BotScope::People])?;
    let id = user_id(&id)?;
    let n = sqlx::query("DELETE FROM sessions WHERE user_id = $1 AND id = $2").bind(id).bind(&session).execute(&s.db).await?.rows_affected();
    if n == 0 {
        return Err(AppError::NotFound("That session has already ended".into()));
    }
    audit(&s.db, Some(user.id), None, "user.session_ended", None, Some(&id.to_string()), "web").await?;
    Ok(Json(ActionResult { undo_token: None, message: "Session signed out".into() }))
}

/// Pending invitation: set or remove one mailbox (no new invitation is sent).
pub async fn set_invite_membership(
    State(s): State<AppState>,
    user: CurrentUser,
    Path(email): Path<String>,
    Json(req): Json<UserMembershipUpdate>,
) -> ApiResult<Json<ActionResult>> {
    require_scope(&user, &[BotScope::People, BotScope::Mailboxes])?;
    let email = email.trim().to_lowercase();
    let inbox = access::inbox(&s.db, &req.inbox_id).await?;
    match req.role {
        Some(role) => {
            invite_one(&s, &user, &inbox, &email, role).await?;
        }
        None => {
            sqlx::query("DELETE FROM invites WHERE lower(email) = $1 AND inbox_id = $2").bind(&email).bind(inbox.id).execute(&s.db).await?;
            audit(&s.db, Some(user.id), Some(inbox.id), "invite.mailbox_removed", None, Some(&email), "web").await?;
        }
    }
    Ok(Json(ActionResult {
        undo_token: None,
        message: match req.role {
            Some(r) => format!("{email} will join {} as {}", inbox.display_name, r.label()),
            None => format!("{} removed from {email}'s invitation", inbox.display_name),
        },
    }))
}

/// Withdraws a pending invitation for every mailbox.
pub async fn delete_invite(State(s): State<AppState>, user: CurrentUser, Path(email): Path<String>) -> ApiResult<Json<ActionResult>> {
    require_scope(&user, &[BotScope::People])?;
    let email = email.trim().to_lowercase();
    let n = sqlx::query("DELETE FROM invites WHERE lower(email) = $1").bind(&email).execute(&s.db).await?.rows_affected();
    if n == 0 {
        return Err(AppError::NotFound("No pending invitation for that address".into()));
    }
    audit(&s.db, Some(user.id), None, "invite.deleted", None, Some(&email), "web").await?;
    Ok(Json(ActionResult { undo_token: None, message: format!("Invitation for {email} deleted") }))
}

pub async fn update_user(
    State(s): State<AppState>,
    user: CurrentUser,
    Path(id): Path<String>,
    Json(req): Json<AdminUserUpdate>,
) -> ApiResult<Json<ActionResult>> {
    require_admin(&user)?;
    let id = Uuid::parse_str(&id).map_err(|_| AppError::NotFound("User not found".into()))?;
    if !req.is_admin {
        let (admins,): (i64,) = sqlx::query_as(&format!("SELECT count(*) FROM users WHERE {} AND id <> $1", crate::firstadmin::REAL_ADMIN))
            .bind(id)
            .fetch_one(&s.db)
            .await?;
        if admins == 0 {
            return Err(AppError::Conflict("There must be at least one PoPosta admin".into()));
        }
    }
    let n = sqlx::query("UPDATE users SET is_admin = $2 WHERE id = $1")
        .bind(id)
        .bind(req.is_admin)
        .execute(&s.db)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(AppError::NotFound("User not found".into()));
    }
    let what = if req.is_admin { "user.admin_granted" } else { "user.admin_revoked" };
    audit(&s.db, Some(user.id), None, what, None, Some(&id.to_string()), "web").await?;
    s.hub.to_user(id, ServerMsg::MembershipChanged).await;
    Ok(Json(ActionResult { undo_token: None, message: if req.is_admin { "PoPosta admin rights granted".into() } else { "PoPosta admin rights removed".into() } }))
}

pub async fn sign_out_user(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<ActionResult>> {
    require_scope(&user, &[BotScope::People])?;
    let id = Uuid::parse_str(&id).map_err(|_| AppError::NotFound("User not found".into()))?;
    let n = sqlx::query("DELETE FROM sessions WHERE user_id = $1").bind(id).execute(&s.db).await?.rows_affected();
    audit(&s.db, Some(user.id), None, "user.signed_out", None, Some(&id.to_string()), "web").await?;
    Ok(Json(ActionResult { undo_token: None, message: format!("Ended {n} session{}", if n == 1 { "" } else { "s" }) }))
}

pub async fn system(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<SystemInfo>> {
    require_scope(&user, &BotScope::ALL)?;
    let domains = s.st.domains().await;
    let count = |sql: &'static str| {
        let db = s.db.clone();
        async move { sqlx::query_as::<_, (i64,)>(sql).fetch_one(&db).await.map(|r| r.0) }
    };
    Ok(Json(SystemInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        public_url: s.cfg.public_url.clone(),
        oidc_issuer: s.oidc.settings().issuer,
        stalwart_url: s.cfg.stalwart.base_url.clone(),
        stalwart_ok: domains.is_ok(),
        domains: domains.map(|d| d.into_iter().map(|(_, n)| n).collect()).unwrap_or_default(),
        users: count("SELECT count(*) FROM users").await?,
        inboxes: count("SELECT count(*) FROM inboxes").await?,
        messages: count("SELECT count(*) FROM mail_index WHERE NOT is_draft").await?,
        pending_invites: count("SELECT count(*) FROM invites WHERE expires_at > now()").await?,
        oidc_client_id: s.oidc.settings().client_id,
        oidc_redirect_uri: format!("{}/auth/callback", s.cfg.public_url),
        oidc_scopes: "openid email profile offline_access".into(),
    }))
}

// ---------------------------------------------------------------------------
// Sign-in provider (OIDC) settings
// ---------------------------------------------------------------------------

async fn auth_info(s: &AppState) -> ApiResult<AuthSettings> {
    let live = s.oidc.settings();
    let pending = crate::auth::load_settings(&s.db, "pending.").await?;
    Ok(AuthSettings {
        source: s.oidc.source().to_string(),
        issuer: live.issuer.clone(),
        client_id: live.client_id.clone(),
        has_secret: !live.client_secret.is_empty(),
        redirect_uri: format!("{}/auth/callback", s.cfg.public_url),
        scopes: "openid email profile offline_access".into(),
        env_override: crate::auth::env_override(),
        pending: pending.map(|p| PendingAuth { issuer: p.issuer, client_id: p.client_id }),
        last_test: crate::auth::last_test(&s.db).await?,
    })
}

pub async fn auth_settings(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<AuthSettings>> {
    require_admin(&user)?;
    Ok(Json(auth_info(&s).await?))
}

/// Stores new provider settings as pending, after checking the provider's
/// discovery document. They go live only after a test sign-in (/auth/test).
pub async fn set_pending_auth(State(s): State<AppState>, user: CurrentUser, Json(req): Json<AuthSettingsInput>) -> ApiResult<Json<AuthSettings>> {
    require_admin(&user)?;
    if crate::auth::env_override() {
        return Err(AppError::Conflict("POPOSTA_AUTH_FROM_ENV is set on the server, so sign-in settings come from poposta.env".into()));
    }
    let issuer = req.issuer.trim().trim_end_matches('/').to_string();
    let client_id = req.client_id.trim().to_string();
    if !(issuer.starts_with("https://") || issuer.starts_with("http://")) {
        return Err(AppError::BadRequest("The issuer must be a URL, e.g. https://login.example.com".into()));
    }
    if client_id.is_empty() {
        return Err(AppError::BadRequest("Enter the client ID".into()));
    }
    let live = s.oidc.settings();
    let client_secret = match req.client_secret.map(|x| x.trim().to_string()).filter(|x| !x.is_empty()) {
        Some(secret) => secret,
        None if !live.client_id.is_empty() && live.client_id == client_id => live.client_secret.clone(),
        None => return Err(AppError::BadRequest("Enter the client secret for this client ID".into())),
    };
    let settings = crate::auth::OidcSettings { issuer, client_id, client_secret };
    crate::auth::Oidc::discover(settings.clone(), &s.cfg.public_url, 0)
        .await
        .map_err(|e| AppError::BadRequest(e.to_string()))?;
    crate::auth::save_pending(&s.db, &settings, user.id).await?;
    audit(&s.db, Some(user.id), None, "auth.settings_pending", None, Some(&format!("{} · {}", settings.issuer, settings.client_id)), "web").await?;
    Ok(Json(auth_info(&s).await?))
}

pub async fn discard_pending_auth(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<AuthSettings>> {
    require_admin(&user)?;
    crate::auth::discard_pending(&s.db).await?;
    Ok(Json(auth_info(&s).await?))
}

/// Display name used as From when sending from this alias.
pub async fn update_alias(
    State(s): State<AppState>,
    user: CurrentUser,
    Path((inbox_ref, address)): Path<(String, String)>,
    Json(req): Json<AliasRequest>,
) -> ApiResult<Json<AdminInbox>> {
    let inbox = require_manager(&s, &user, &inbox_ref).await?;
    let name = req.display_name.as_deref().map(str::trim).filter(|n| !n.is_empty());
    let n = sqlx::query("UPDATE inbox_aliases SET display_name = $3 WHERE inbox_id = $1 AND address = $2")
        .bind(inbox.id)
        .bind(address.to_lowercase())
        .bind(name)
        .execute(&s.db)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(AppError::NotFound("Alias not found".into()));
    }
    audit(&s.db, Some(user.id), Some(inbox.id), "alias.renamed", None, Some(&address), "web").await?;
    Ok(Json(admin_inbox(&s.db, &inbox).await?))
}

/// The one signature of a mailbox (Managers and mail-admins).
pub async fn set_mailbox_signature(
    State(s): State<AppState>,
    user: CurrentUser,
    Path(inbox_ref): Path<String>,
    Json(req): Json<MailboxSignatureUpdate>,
) -> ApiResult<Json<AdminInbox>> {
    let inbox = require_manager(&s, &user, &inbox_ref).await?;
    crate::signatures::validate_mailbox_signature(&req.body)?;
    sqlx::query("UPDATE inboxes SET signature = $2 WHERE id = $1").bind(inbox.id).bind(req.body.trim()).execute(&s.db).await?;
    audit(&s.db, Some(user.id), Some(inbox.id), "signature.mailbox_updated", None, None, "web").await?;
    Ok(Json(admin_inbox(&s.db, &inbox).await?))
}

/// Admin: give a user a role in a mailbox, or remove them from it.
pub async fn set_user_membership(
    State(s): State<AppState>,
    user: CurrentUser,
    Path(id): Path<String>,
    Json(req): Json<UserMembershipUpdate>,
) -> ApiResult<Json<ActionResult>> {
    require_scope(&user, &[BotScope::People, BotScope::Mailboxes])?;
    let uid = Uuid::parse_str(&id).map_err(|_| AppError::NotFound("User not found".into()))?;
    let inbox = access::inbox(&s.db, &req.inbox_id).await?;
    let (email,): (String,) = sqlx::query_as("SELECT email FROM users WHERE id = $1")
        .bind(uid)
        .fetch_optional(&s.db)
        .await?
        .ok_or_else(|| AppError::NotFound("User not found".into()))?;
    if crate::bots::is_bot(&s.db, uid).await? {
        return Err(crate::bots::managed_elsewhere());
    }
    match req.role {
        Some(role) => {
            sqlx::query(
                "INSERT INTO memberships (principal_id, inbox_id, role) VALUES ($1, $2, $3)
                 ON CONFLICT (principal_id, inbox_id) DO UPDATE SET role = $3",
            )
            .bind(uid)
            .bind(inbox.id)
            .bind(role.as_str())
            .execute(&s.db)
            .await?;
        }
        None => {
            sqlx::query("DELETE FROM memberships WHERE principal_id = $1 AND inbox_id = $2").bind(uid).bind(inbox.id).execute(&s.db).await?;
            sqlx::query("DELETE FROM user_signatures WHERE user_id = $1 AND inbox_id = $2").bind(uid).bind(inbox.id).execute(&s.db).await?;
        }
    }
    let what = req.role.map(|r| r.as_str()).unwrap_or("removed");
    audit(&s.db, Some(user.id), Some(inbox.id), "member.role_changed", None, Some(&format!("{email}: {what}")), "web").await?;
    s.hub.to_user(uid, ServerMsg::MembershipChanged).await;
    Ok(Json(ActionResult {
        undo_token: None,
        message: match req.role {
            Some(r) => format!("{} is now {} in {}", email, r.label(), inbox.display_name),
            None => format!("{} removed from {}", email, inbox.display_name),
        },
    }))
}

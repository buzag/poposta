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
        Err(AppError::Forbidden("Mail-admin rights required".into()))
    }
}

/// Admins, or Managers of this inbox.
async fn require_manager(s: &AppState, user: &CurrentUser, inbox_ref: &str) -> ApiResult<InboxRow> {
    let inbox = access::inbox(&s.db, inbox_ref).await?;
    if user.is_admin {
        return Ok(inbox);
    }
    match access::role_in(&s.db, user.id, inbox.id).await? {
        Some(r) if r.can_manage_members() => Ok(inbox),
        _ => Err(AppError::Forbidden("Manager role required".into())),
    }
}

async fn members_of(db: &PgPool, inbox: Uuid) -> ApiResult<Vec<Member>> {
    let rows: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        "SELECT u.id, u.name, u.email, m.role FROM memberships m JOIN users u ON u.id = m.principal_id
         WHERE m.inbox_id = $1 ORDER BY lower(u.name)",
    )
    .bind(inbox)
    .fetch_all(db)
    .await?;
    let mut out: Vec<Member> = rows
        .into_iter()
        .map(|(id, n, e, r)| Member {
            person: Some(access::person(id, &n, &e)),
            email: e,
            role: Role::parse(&r).unwrap_or(Role::Viewer),
            pending: false,
        })
        .collect();
    let invites: Vec<(String, String)> =
        sqlx::query_as("SELECT email, role FROM invites WHERE inbox_id = $1 AND expires_at > now() ORDER BY email")
            .bind(inbox)
            .fetch_all(db)
            .await?;
    out.extend(invites.into_iter().map(|(e, r)| Member { person: None, email: e, role: Role::parse(&r).unwrap_or(Role::Viewer), pending: true }));
    Ok(out)
}

async fn admin_inbox(db: &PgPool, i: &InboxRow) -> ApiResult<AdminInbox> {
    Ok(AdminInbox {
        id: i.id.to_string(),
        slug: i.slug.clone(),
        address: i.address.clone(),
        display_name: i.display_name.clone(),
        domain: i.domain.clone(),
        aliases: access::aliases(db, i.id).await?,
        autolabel_mode: i.autolabel_mode.clone(),
        members: members_of(db, i.id).await?,
        icon: i.icon.clone(),
    })
}

pub async fn overview(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<AdminOverview>> {
    // Admins see everything; Managers see the inboxes they manage.
    let inboxes = if user.is_admin {
        access::all_inboxes(&s.db).await?
    } else {
        access::my_inboxes(&s.db, user.id)
            .await?
            .into_iter()
            .filter(|(_, r)| r.can_manage_members())
            .map(|(i, _)| i)
            .collect()
    };
    if inboxes.is_empty() && !user.is_admin {
        return Err(AppError::Forbidden("Manager role or mail-admin rights required".into()));
    }
    let mut out = Vec::new();
    for i in &inboxes {
        out.push(admin_inbox(&s.db, i).await?);
    }
    let users: Vec<(Uuid, String, String)> = sqlx::query_as("SELECT id, name, email FROM users ORDER BY lower(name)")
        .fetch_all(&s.db)
        .await?;
    let domains = if user.is_admin {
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
    let taken: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM inboxes WHERE address = $1 OR slug = $2")
        .bind(&address)
        .bind(&local)
        .fetch_optional(db)
        .await?;
    if taken.is_some() {
        return Err(AppError::Conflict("An inbox with that address already exists".into()));
    }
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
        .bind(&local)
        .bind(&address)
        .bind(&display)
        .bind(&domain)
        .bind(&principal)
        .execute(db)
        .await?;
    if !req.signature_body.trim().is_empty() {
        sqlx::query("INSERT INTO signatures (id, inbox_id, name, body_html, updated_by) VALUES ($1, $2, $3, $4, $5)")
            .bind(Uuid::new_v4())
            .bind(id)
            .bind(if req.signature_name.trim().is_empty() { "Default" } else { req.signature_name.trim() })
            .bind(&req.signature_body)
            .bind(actor)
            .execute(db)
            .await?;
    }
    audit(db, actor, Some(id), "inbox.created", None, Some(&address), "web").await?;
    access::inbox(db, &id.to_string()).await
}

pub async fn create_inbox(State(s): State<AppState>, user: CurrentUser, Json(req): Json<CreateInboxRequest>) -> ApiResult<Json<AdminInbox>> {
    require_admin(&user)?;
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

pub async fn delete_inbox(State(s): State<AppState>, user: CurrentUser, Path(inbox_ref): Path<String>) -> ApiResult<Json<ActionResult>> {
    require_admin(&user)?;
    let inbox = access::inbox(&s.db, &inbox_ref).await?;
    let members: Vec<(Uuid,)> = sqlx::query_as("SELECT principal_id FROM memberships WHERE inbox_id = $1")
        .bind(inbox.id)
        .fetch_all(&s.db)
        .await?;
    st_delete(&s.st, &inbox.stalwart_principal_id).await;
    sqlx::query("DELETE FROM inboxes WHERE id = $1").bind(inbox.id).execute(&s.db).await?;
    audit(&s.db, Some(user.id), None, "inbox.deleted", None, Some(&inbox.address), "web").await?;
    for (m,) in members {
        s.hub.to_user(m, ServerMsg::MembershipChanged).await;
    }
    Ok(Json(ActionResult { undo_token: None, message: format!("{} deleted", inbox.address) }))
}

async fn st_delete(st: &Stalwart, principal: &str) {
    if let Err(e) = st.delete_group(principal).await {
        tracing::warn!(error = %e, "could not delete Stalwart group");
    }
}

/// Adds an existing user as a member, or records an invite that becomes a
/// membership on that person's first sign-in.
async fn invite_one(s: &AppState, by: &CurrentUser, inbox: &InboxRow, raw: &str, role: Role) -> ApiResult<()> {
    let email = raw.trim().to_lowercase();
    if email.is_empty() {
        return Ok(());
    }
    if !recipients::valid(&email) {
        return Err(AppError::BadRequest(format!("{email} is not a valid address")));
    }
    let existing: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM users WHERE lower(email) = $1").bind(&email).fetch_optional(&s.db).await?;
    match existing {
        Some((uid,)) => {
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
        }
    }
    audit(&s.db, Some(by.id), Some(inbox.id), "member.invited", None, Some(&format!("{email} as {}", role.as_str())), "web").await
}

pub async fn invite(State(s): State<AppState>, user: CurrentUser, Path(inbox_ref): Path<String>, Json(req): Json<InviteRequest>) -> ApiResult<Json<AdminInbox>> {
    let inbox = require_manager(&s, &user, &inbox_ref).await?;
    for raw in &req.emails {
        invite_one(&s, &user, &inbox, raw, req.role).await?;
    }
    Ok(Json(admin_inbox(&s.db, &inbox).await?))
}

/// Admin "Invite person": one email, any number of mailboxes.
pub async fn admin_invite(State(s): State<AppState>, user: CurrentUser, Json(req): Json<AdminInviteRequest>) -> ApiResult<Json<ActionResult>> {
    require_admin(&user)?;
    if req.inbox_ids.is_empty() {
        return Err(AppError::BadRequest("Pick at least one mailbox".into()));
    }
    for id in &req.inbox_ids {
        let inbox = access::inbox(&s.db, id).await?;
        invite_one(&s, &user, &inbox, &req.email, req.role).await?;
    }
    Ok(Json(ActionResult {
        undo_token: None,
        message: format!("{} added to {} mailbox{}", req.email.trim(), req.inbox_ids.len(), if req.inbox_ids.len() == 1 { "" } else { "es" }),
    }))
}

/// Mailbox icon: a small square image the browser already cropped/resized.
pub async fn set_icon(State(s): State<AppState>, user: CurrentUser, Path(inbox_ref): Path<String>, Json(req): Json<IconRequest>) -> ApiResult<Json<AdminInbox>> {
    require_admin(&user)?;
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
    require_admin(&user)?;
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
            })
            .collect(),
    ))
}

pub async fn add_domain(State(s): State<AppState>, user: CurrentUser, Json(req): Json<DomainRequest>) -> ApiResult<Json<ActionResult>> {
    require_admin(&user)?;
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

pub async fn delete_domain(State(s): State<AppState>, user: CurrentUser, Path(name): Path<String>) -> ApiResult<Json<ActionResult>> {
    require_admin(&user)?;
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
                sqlx::query("DELETE FROM signature_choices WHERE user_id = $1 AND inbox_id = $2")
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
    require_admin(&user)?;
    let inbox = access::inbox(&s.db, &inbox_ref).await?;
    let address = req.address.trim().to_lowercase();
    if !recipients::valid(&address) {
        return Err(AppError::BadRequest("That is not a valid address".into()));
    }
    let mut aliases = access::aliases(&s.db, inbox.id).await?;
    if aliases.contains(&address) || address == inbox.address {
        return Err(AppError::Conflict("Alias already exists".into()));
    }
    aliases.push(address.clone());
    s.st.set_group_aliases(&inbox.stalwart_principal_id, &aliases).await?;
    sqlx::query("INSERT INTO inbox_aliases (inbox_id, address) VALUES ($1, $2)").bind(inbox.id).bind(&address).execute(&s.db).await?;
    audit(&s.db, Some(user.id), Some(inbox.id), "alias.added", None, Some(&address), "web").await?;
    Ok(Json(admin_inbox(&s.db, &inbox).await?))
}

pub async fn remove_alias(State(s): State<AppState>, user: CurrentUser, Path((inbox_ref, address)): Path<(String, String)>) -> ApiResult<Json<AdminInbox>> {
    require_admin(&user)?;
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
}

pub async fn audit_log(s: &AppState, user: &CurrentUser, q: &AuditQuery) -> ApiResult<Vec<AuditEntry>> {
    let inbox = match &q.inbox {
        Some(r) if !r.is_empty() => Some(require_manager(s, user, r).await?.id),
        _ => {
            require_admin(user)?;
            None
        }
    };
    let rows: Vec<(DateTime<Utc>, Option<String>, Option<String>, String, Option<String>, Option<String>, String)> = sqlx::query_as(
        "SELECT a.at, u.name, i.address, a.action, a.thread_id, a.reason, a.via FROM audit_log a
         LEFT JOIN users u ON u.id = a.principal_id LEFT JOIN inboxes i ON i.id = a.inbox_id
         WHERE ($1::uuid IS NULL OR a.inbox_id = $1) ORDER BY a.id DESC LIMIT $2",
    )
    .bind(inbox)
    .bind(q.limit.unwrap_or(200).clamp(1, 1000))
    .fetch_all(&s.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(at, actor, inbox, action, thread_id, detail, via)| AuditEntry { at: at.timestamp_millis(), actor, inbox, action, thread_id, detail, via })
        .collect())
}

pub async fn audit_handler(State(s): State<AppState>, user: CurrentUser, Query(q): Query<AuditQuery>) -> ApiResult<Json<Vec<AuditEntry>>> {
    Ok(Json(audit_log(&s, &user, &q).await?))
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

pub async fn users(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<Vec<AdminUser>>> {
    require_admin(&user)?;
    let rows: Vec<(Uuid, String, String, bool, Option<DateTime<Utc>>, i64)> = sqlx::query_as(
        "SELECT u.id, u.name, u.email, u.is_admin, u.last_login,
                (SELECT count(*) FROM sessions s WHERE s.user_id = u.id AND s.expires_at > now())
         FROM users u ORDER BY lower(u.name)",
    )
    .fetch_all(&s.db)
    .await?;
    let ms: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        "SELECT m.principal_id, i.slug, i.display_name, m.role FROM memberships m JOIN inboxes i ON i.id = m.inbox_id ORDER BY i.display_name",
    )
    .fetch_all(&s.db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|(id, name, email, is_admin, last, sessions)| AdminUser {
                person: access::person(id, &name, &email),
                is_admin,
                last_login: last.map(|t| t.timestamp_millis()),
                sessions,
                memberships: ms
                    .iter()
                    .filter(|m| m.0 == id)
                    .map(|m| UserMembership { inbox_slug: m.1.clone(), inbox_name: m.2.clone(), role: Role::parse(&m.3).unwrap_or(Role::Viewer) })
                    .collect(),
            })
            .collect(),
    ))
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
        let (admins,): (i64,) = sqlx::query_as("SELECT count(*) FROM users WHERE is_admin AND id <> $1")
            .bind(id)
            .fetch_one(&s.db)
            .await?;
        if admins == 0 {
            return Err(AppError::Conflict("There must be at least one mail-admin".into()));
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
    Ok(Json(ActionResult { undo_token: None, message: if req.is_admin { "Mail-admin rights granted".into() } else { "Mail-admin rights removed".into() } }))
}

pub async fn sign_out_user(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<ActionResult>> {
    require_admin(&user)?;
    let id = Uuid::parse_str(&id).map_err(|_| AppError::NotFound("User not found".into()))?;
    let n = sqlx::query("DELETE FROM sessions WHERE user_id = $1").bind(id).execute(&s.db).await?.rows_affected();
    audit(&s.db, Some(user.id), None, "user.signed_out", None, Some(&id.to_string()), "web").await?;
    Ok(Json(ActionResult { undo_token: None, message: format!("Ended {n} session{}", if n == 1 { "" } else { "s" }) }))
}

pub async fn system(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<SystemInfo>> {
    require_admin(&user)?;
    let domains = s.st.domains().await;
    let count = |sql: &'static str| {
        let db = s.db.clone();
        async move { sqlx::query_as::<_, (i64,)>(sql).fetch_one(&db).await.map(|r| r.0) }
    };
    Ok(Json(SystemInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        public_url: s.cfg.public_url.clone(),
        oidc_issuer: s.cfg.oidc_issuer.clone(),
        first_admin: s.cfg.first_admin_email.clone(),
        stalwart_url: s.cfg.stalwart.base_url.clone(),
        stalwart_ok: domains.is_ok(),
        domains: domains.map(|d| d.into_iter().map(|(_, n)| n).collect()).unwrap_or_default(),
        users: count("SELECT count(*) FROM users").await?,
        inboxes: count("SELECT count(*) FROM inboxes").await?,
        messages: count("SELECT count(*) FROM mail_index WHERE NOT is_draft").await?,
        pending_invites: count("SELECT count(*) FROM invites WHERE expires_at > now()").await?,
        oidc_client_id: s.cfg.oidc_client_id.clone(),
        oidc_redirect_uri: format!("{}/auth/callback", s.cfg.public_url),
        oidc_scopes: "openid email profile offline_access".into(),
    }))
}

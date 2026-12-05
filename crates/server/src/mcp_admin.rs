//! Admin tools of the MCP server, for admin keys (ppa_…): set up and run a
//! PoPosta installation from an AI assistant. Each tool calls the same
//! handler as the admin pages, so the rules (and the audit log) are the same.

use crate::auth::CurrentUser;
use crate::error::AppError;
use crate::mcp::{arg, need, query};
use crate::{admin, adminkeys, bots, AppState};
use axum::extract::{Path, Query, State};
use axum::Json;
use chrono::{Duration, Utc};
use poposta_api_types::*;
use serde_json::{json, Value};

pub const INSTRUCTIONS: &str = "PoPosta admin access: shared mailboxes for teams on its own mail server (Stalwart). \
    Start with server_info: it shows what is set up and what is missing. Typical setup: add_domain, publish the DNS \
    records it returns at the DNS provider (check with list_domains), create_mailbox, add_members (people sign in to \
    the web app through the sign-in provider: set_sign_in_provider), then create_bot for each AI assistant that should \
    work in a mailbox; create_bot returns the key with copy-paste setup commands for Claude Code, Codex and Hermes. \
    The mailbox tools (list_threads, get_thread, create_draft...) work in mailboxes this admin is a member of. \
    Deleting things is permanent: confirm with the user first.";

const ADMIN_TOOLS: [&str; 24] = [
    "server_info", "list_domains", "add_domain", "delete_domain", "list_all_mailboxes", "create_mailbox", "update_mailbox",
    "delete_mailbox", "add_alias", "remove_alias", "add_members", "set_member_role", "list_users", "set_admin",
    "create_bot", "list_bots", "new_bot_key", "delete_bot", "sign_in_settings", "set_sign_in_provider",
    "browser_sign_in_link", "audit_log", "list_admin_keys", "manage_admin_key",
];

pub fn is_admin_tool(name: &str) -> bool {
    ADMIN_TOOLS.contains(&name)
}

pub fn tools() -> Value {
    let mailbox = json!({"type": "string", "description": "Mailbox address (e.g. info@example.com) or slug"});
    let role = json!({"type": "string", "enum": ["viewer", "drafter", "user", "manager"],
        "description": "viewer: read; drafter: also write shared drafts; user: also send and organize; manager: also manage the mailbox's people and bots"});
    let bot_role = json!({"type": "string", "enum": ["viewer", "drafter", "user"],
        "description": "viewer: read and search; drafter: also write shared drafts (people review and send); user: also send and organize"});
    let days = json!({"type": "integer", "minimum": 1, "description": "Key expiry in days; leave out for a key that doesn't expire"});
    let ro = json!({"readOnlyHint": true});
    let destructive = json!({"destructiveHint": true});
    json!([
        {"name": "server_info", "title": "Server status",
         "description": "Version, public URL, mail domains, sign-in provider, counts, and the setup steps still missing.",
         "inputSchema": {"type": "object", "properties": {}}, "annotations": ro},
        {"name": "list_domains", "title": "List mail domains",
         "description": "Mail domains with the DNS records to publish for each (MX, SPF, DKIM, DMARC...) and the addresses using them.",
         "inputSchema": {"type": "object", "properties": {}}, "annotations": ro},
        {"name": "add_domain", "title": "Add a mail domain",
         "description": "Adds a mail domain (DKIM keys are generated) and returns the DNS records to publish before mail can flow.",
         "inputSchema": {"type": "object", "properties": {"domain": {"type": "string", "description": "e.g. example.com"}}, "required": ["domain"]}},
        {"name": "delete_domain", "title": "Delete a mail domain",
         "description": "Deletes a domain and its DKIM keys. Only possible when no mailbox or alias uses it.",
         "inputSchema": {"type": "object", "properties": {"domain": {"type": "string"}}, "required": ["domain"]}, "annotations": destructive},
        {"name": "list_all_mailboxes", "title": "List all mailboxes",
         "description": "Every mailbox with its aliases, members (people, invitations and bots) and their roles.",
         "inputSchema": {"type": "object", "properties": {}}, "annotations": ro},
        {"name": "create_mailbox", "title": "Create a mailbox",
         "description": "Creates a shared mailbox on an existing domain. This admin becomes its Manager.",
         "inputSchema": {"type": "object", "properties": {
             "address": {"type": "string", "description": "e.g. support@example.com"},
             "name": {"type": "string", "description": "Display name, e.g. \"Customer Support\""},
             "signature": {"type": "string", "description": "Optional mailbox signature; {{name}}, {{email}}, {{inbox}} are filled in"},
         }, "required": ["address"]}},
        {"name": "update_mailbox", "title": "Change mailbox settings",
         "description": "Display name, and whether inbox+label@ addresses may create new labels.",
         "inputSchema": {"type": "object", "properties": {
             "mailbox": mailbox, "name": {"type": "string"},
             "plus_address_labels": {"type": "string", "enum": ["existing", "create"], "description": "existing: only apply existing labels (default); create: also create new ones"},
         }, "required": ["mailbox"]}},
        {"name": "delete_mailbox", "title": "Delete a mailbox",
         "description": "Deletes a mailbox from PoPosta with its members, bots, labels and drafts. By default its mail server \
             mailbox and all its mail are deleted too; keep_mail_on_server keeps them (creating the address again brings them back).",
         "inputSchema": {"type": "object", "properties": {
             "mailbox": mailbox,
             "confirm_address": {"type": "string", "description": "The mailbox's full address again, as confirmation"},
             "keep_mail_on_server": {"type": "boolean"},
         }, "required": ["mailbox", "confirm_address"]}, "annotations": destructive},
        {"name": "add_alias", "title": "Add an alias",
         "description": "Another address on the mailbox's own domain that delivers into it and can be used as From. Give just the part before @ (e.g. \"gabor\") or the full address.",
         "inputSchema": {"type": "object", "properties": {
             "mailbox": mailbox, "address": {"type": "string"}, "name": {"type": "string", "description": "From name for this address (default the mailbox name)"},
         }, "required": ["mailbox", "address"]}},
        {"name": "remove_alias", "title": "Remove an alias",
         "inputSchema": {"type": "object", "properties": {"mailbox": mailbox, "address": {"type": "string"}}, "required": ["mailbox", "address"]},
         "description": "Stops an alias delivering into the mailbox.", "annotations": destructive},
        {"name": "add_members", "title": "Add people to a mailbox",
         "description": "Adds people by email with a role. People who never signed in get an invitation that applies at their first sign-in to the web app.",
         "inputSchema": {"type": "object", "properties": {
             "mailbox": mailbox, "emails": {"type": "string", "description": "Comma-separated email addresses"}, "role": role,
         }, "required": ["mailbox", "emails", "role"]}},
        {"name": "set_member_role", "title": "Change or remove a member",
         "description": "Changes a person's role in a mailbox, or removes them (role \"remove\").",
         "inputSchema": {"type": "object", "properties": {
             "mailbox": mailbox, "email": {"type": "string"},
             "role": {"type": "string", "enum": ["viewer", "drafter", "user", "manager", "remove"]},
         }, "required": ["mailbox", "email", "role"]}},
        {"name": "list_users", "title": "List people",
         "description": "Everyone who signed in or is invited, with admin rights, last sign-in and mailboxes.",
         "inputSchema": {"type": "object", "properties": {}}, "annotations": ro},
        {"name": "set_admin", "title": "Grant or remove PoPosta admin",
         "description": "PoPosta admins create mailboxes, domains and bots and manage everyone (they read mail only where they are members).",
         "inputSchema": {"type": "object", "properties": {"email": {"type": "string"}, "admin": {"type": "boolean"}}, "required": ["email", "admin"]}},
        {"name": "create_bot", "title": "Create a bot with a key",
         "description": "A bot is an AI assistant's access to one mailbox with a restricted role. Returns its key (shown only now) \
             with copy-paste setup commands for Claude Code, Codex, Hermes and other MCP clients, and a prompt for the assistant.",
         "inputSchema": {"type": "object", "properties": {
             "mailbox": mailbox, "name": {"type": "string", "description": "e.g. \"Claude for Anna\""}, "role": bot_role, "expires_in_days": days,
         }, "required": ["mailbox", "name", "role"]}},
        {"name": "list_bots", "title": "List bots",
         "description": "Bots with their mailbox, role, key prefix, expiry and last use.",
         "inputSchema": {"type": "object", "properties": {"mailbox": {"type": "string", "description": "Only this mailbox's bots"}}}, "annotations": ro},
        {"name": "new_bot_key", "title": "Give a bot a new key",
         "description": "Replaces the bot's key (the old one stops at once) and returns the new key with setup commands.",
         "inputSchema": {"type": "object", "properties": {"bot_id": {"type": "string"}, "expires_in_days": days}, "required": ["bot_id"]}},
        {"name": "delete_bot", "title": "Delete a bot",
         "description": "Deletes a bot: its key stops working and its own drafts are removed.",
         "inputSchema": {"type": "object", "properties": {"bot_id": {"type": "string"}}, "required": ["bot_id"]}, "annotations": destructive},
        {"name": "sign_in_settings", "title": "Sign-in provider settings",
         "description": "The OIDC provider people use to sign in to the web app, the redirect URI to register there, and any settings waiting for a test.",
         "inputSchema": {"type": "object", "properties": {}}, "annotations": ro},
        {"name": "set_sign_in_provider", "title": "Set the sign-in provider",
         "description": "Saves OIDC settings (Zitadel, Keycloak, Authentik, Google, ...). They become active after one successful test \
             sign-in by a PoPosta admin in a browser: open the returned test_link.",
         "inputSchema": {"type": "object", "properties": {
             "issuer": {"type": "string", "description": "e.g. https://login.example.com"},
             "client_id": {"type": "string"},
             "client_secret": {"type": "string", "description": "Leave out to keep the current secret for the same client"},
         }, "required": ["issuer", "client_id"]}},
        {"name": "browser_sign_in_link", "title": "Sign in to the web app",
         "description": "A one-time link (15 minutes) that signs this admin in to the web app for a day, even without a sign-in provider.",
         "inputSchema": {"type": "object", "properties": {"path": {"type": "string", "description": "Page to open, default /admin/system"}}}},
        {"name": "audit_log", "title": "Audit log",
         "description": "Newest first: sign-ins, sends, deletes, membership and settings changes, thread actions.",
         "inputSchema": {"type": "object", "properties": {
             "mailbox": {"type": "string", "description": "Only this mailbox"},
             "limit": {"type": "integer", "minimum": 1, "maximum": 500}, "offset": {"type": "integer", "minimum": 0},
         }}, "annotations": ro},
        {"name": "list_admin_keys", "title": "List admin keys",
         "description": "Admin keys (like the one in use) with owner, prefix, expiry and last use.",
         "inputSchema": {"type": "object", "properties": {}}, "annotations": ro},
        {"name": "manage_admin_key", "title": "Create or revoke an admin key",
         "description": "create: a new admin key for a PoPosta admin (default this one), shown only now. revoke: stops a key at once.",
         "inputSchema": {"type": "object", "properties": {
             "action": {"type": "string", "enum": ["create", "revoke"]},
             "name": {"type": "string", "description": "For create"}, "owner_email": {"type": "string", "description": "For create: a PoPosta admin"},
             "expires_in_days": days, "key_id": {"type": "string", "description": "For revoke"},
         }, "required": ["action"]}, "annotations": destructive},
    ])
}

fn to_json<T: serde::Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

fn role_arg(args: &Value, key: &str) -> Result<Role, AppError> {
    let r = need(args, key)?;
    Role::parse(&r.to_lowercase()).ok_or_else(|| AppError::BadRequest(format!("Unknown role: {r}")))
}

fn expiry_ms(args: &Value) -> Result<Option<Millis>, AppError> {
    match args.get("expires_in_days") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let d = v.as_i64().filter(|d| *d >= 1).ok_or_else(|| AppError::BadRequest("expires_in_days must be a whole number of days".into()))?;
            Ok(Some((Utc::now() + Duration::days(d)).timestamp_millis()))
        }
    }
}

/// A bot key with everything needed to hand it over.
fn key_handover(s: &AppState, issued: &BotKeyIssued) -> Value {
    let setup = mcp_setup(&s.cfg.public_url, &format!("poposta-{}", issued.bot.inbox_slug), &issued.key);
    json!({
        "bot": bot_json(&issued.bot),
        "key": issued.key,
        "setup": setup,
        "prompt_for_the_assistant": issued.prompt,
        "note": "The key is shown only now. Give the user the setup command for their client (Claude Code, Codex or Hermes); \
            the prompt tells their assistant how to work in the mailbox.",
    })
}

fn bot_json(b: &BotInfo) -> Value {
    json!({
        "bot_id": b.id, "name": b.name, "mailbox": b.inbox_address, "role": b.role.as_str(),
        "key_prefix": b.key.as_ref().map(|k| format!("{}…", k.prefix)),
        "expires_at": b.key.as_ref().and_then(|k| k.expires_at).map(crate::mcp::iso),
        "expired": b.key.as_ref().is_some_and(|k| k.expired),
        "last_used": b.key.as_ref().and_then(|k| k.last_used).map(crate::mcp::iso),
    })
}

async fn user_id_by_email(s: &AppState, email: &str) -> Result<String, AppError> {
    let r: Option<(uuid::Uuid,)> = sqlx::query_as("SELECT id FROM users WHERE lower(email) = $1 AND kind = 'person'")
        .bind(email.trim().to_lowercase())
        .fetch_optional(&s.db)
        .await?;
    Ok(r.ok_or_else(|| AppError::NotFound(format!("No person with the email {email} has signed in yet")))?.0.to_string())
}

pub async fn call(s: &AppState, user: &CurrentUser, name: &str, args: &Value) -> Result<Value, AppError> {
    let st = || State(s.clone());
    let u = || user.clone();
    match name {
        "server_info" => {
            let sys = admin::system(st(), u()).await?.0;
            let auth = admin::auth_settings(st(), u()).await?.0;
            let domains = admin::domains(st(), u()).await?.0;
            let mut todo = Vec::new();
            if domains.is_empty() {
                todo.push("Add your mail domain with add_domain and publish the DNS records it returns.".to_string());
            }
            if sys.inboxes == 0 {
                todo.push("Create a shared mailbox with create_mailbox.".into());
            }
            if auth.issuer.is_empty() {
                todo.push(format!(
                    "No sign-in provider yet, so people can't open the web app. Register {} as redirect URI at your OIDC provider, then set_sign_in_provider.",
                    auth.redirect_uri
                ));
            }
            if sys.public_url.starts_with("http://localhost") {
                todo.push("POPOSTA_PUBLIC_URL is localhost: links and MCP setup commands only work on this machine. Restart the container with the real URL.".into());
            }
            Ok(json!({
                "version": sys.version, "public_url": sys.public_url, "mcp_url": format!("{}/mcp", sys.public_url.trim_end_matches('/')),
                "mail_server_ok": sys.stalwart_ok, "domains": sys.domains,
                "sign_in_provider": if auth.issuer.is_empty() { Value::Null } else { json!({"issuer": auth.issuer, "client_id": auth.client_id}) },
                "pending_sign_in_provider": to_json(&auth.pending),
                "people": sys.users, "mailboxes": sys.inboxes, "messages": sys.messages, "pending_invitations": sys.pending_invites,
                "acting_as": user.email,
                "next_steps": todo,
            }))
        }
        "list_domains" => {
            let d = admin::domains(st(), u()).await?.0;
            Ok(json!({"domains": d.iter().map(|d| json!({
                "domain": d.name, "enabled": d.enabled, "plus_addressing": d.sub_addressing,
                "addresses": d.addresses, "dns_records": d.dns_zone,
            })).collect::<Vec<_>>()}))
        }
        "add_domain" => {
            let domain = need(args, "domain")?.trim().trim_end_matches('.').to_lowercase();
            let r = admin::add_domain(st(), u(), Json(DomainRequest { name: domain.clone() })).await?.0;
            let zone = admin::domains(st(), u()).await?.0.into_iter().find(|d| d.name == domain).map(|d| d.dns_zone).unwrap_or_default();
            Ok(json!({
                "message": r.message,
                "dns_records": zone,
                "note": "Publish at least the MX, SPF (TXT), DKIM (TXT ..._domainkey) and DMARC (_dmarc TXT) records, plus an A record \
                    for the mail hostname pointing at this server, and set its reverse DNS (PTR) at the hosting provider. \
                    The SRV, autoconfig and MTA-STS records are optional.",
            }))
        }
        "delete_domain" => Ok(json!({"message": admin::delete_domain(st(), u(), Path(need(args, "domain")?.to_string())).await?.0.message})),
        "list_all_mailboxes" => {
            let o = admin::overview(st(), u()).await?.0;
            Ok(json!({"mailboxes": o.inboxes.iter().map(|i| json!({
                "address": i.address, "slug": i.slug, "name": i.display_name,
                "aliases": i.aliases.iter().map(|a| &a.address).collect::<Vec<_>>(),
                "plus_address_labels": i.autolabel_mode,
                "members": i.members.iter().map(|m| json!({
                    "email": if m.bot { m.person.as_ref().map(|p| p.name.clone()).unwrap_or_default() } else { m.email.clone() },
                    "role": m.role.as_str(), "bot": m.bot, "invited": m.pending,
                    "last_active": m.last_active.map(crate::mcp::iso),
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(), "domains": o.domains}))
        }
        "create_mailbox" => {
            let address = need(args, "address")?.trim().to_lowercase();
            let (local, domain) = address.split_once('@').ok_or_else(|| AppError::BadRequest("Give a full address such as info@example.com".into()))?;
            let req = CreateInboxRequest {
                local_part: local.to_string(),
                domain: domain.to_string(),
                display_name: arg(args, "name").unwrap_or_default().to_string(),
                signature_name: String::new(),
                signature_body: arg(args, "signature").unwrap_or_default().to_string(),
            };
            let i = admin::create_inbox(st(), u(), Json(req)).await?.0;
            Ok(json!({"message": format!("{} created; you are its Manager", i.address), "address": i.address, "slug": i.slug, "name": i.display_name}))
        }
        "update_mailbox" => {
            let mailbox = need(args, "mailbox")?;
            let o = admin::overview(st(), u()).await?.0;
            let cur = o.inboxes.iter().find(|i| i.address.eq_ignore_ascii_case(mailbox) || i.slug == mailbox)
                .ok_or_else(|| AppError::NotFound(format!("No mailbox {mailbox}")))?;
            let req = InboxSettingsRequest {
                display_name: arg(args, "name").unwrap_or(&cur.display_name).to_string(),
                autolabel_mode: arg(args, "plus_address_labels").unwrap_or(&cur.autolabel_mode).to_string(),
            };
            let i = admin::update_inbox(st(), u(), Path(cur.id.clone()), Json(req)).await?.0;
            Ok(json!({"message": "Mailbox updated", "address": i.address, "name": i.display_name, "plus_address_labels": i.autolabel_mode}))
        }
        "delete_mailbox" => {
            let mailbox = need(args, "mailbox")?;
            let inbox = crate::access::inbox(&s.db, mailbox).await?;
            if !need(args, "confirm_address")?.eq_ignore_ascii_case(&inbox.address) {
                return Err(AppError::BadRequest(format!("confirm_address must be {}", inbox.address)));
            }
            let keep = args.get("keep_mail_on_server").and_then(Value::as_bool).unwrap_or(false);
            let q = Query(admin::DeleteInboxQuery { keep_stalwart: keep });
            Ok(json!({"message": admin::delete_inbox(st(), u(), Path(inbox.id.to_string()), q).await?.0.message}))
        }
        "add_alias" => {
            let req = AliasRequest { address: need(args, "address")?.to_lowercase(), display_name: arg(args, "name").map(str::to_string) };
            let i = admin::add_alias(st(), u(), Path(need(args, "mailbox")?.to_string()), Json(req)).await?.0;
            Ok(json!({"message": "Alias added", "mailbox": i.address, "aliases": i.aliases.iter().map(|a| &a.address).collect::<Vec<_>>()}))
        }
        "remove_alias" => {
            let i = admin::remove_alias(st(), u(), Path((need(args, "mailbox")?.to_string(), need(args, "address")?.to_lowercase()))).await?.0;
            Ok(json!({"message": "Alias removed", "mailbox": i.address, "aliases": i.aliases.iter().map(|a| &a.address).collect::<Vec<_>>()}))
        }
        "add_members" => {
            let emails: Vec<String> = need(args, "emails")?.split([',', ';', ' ', '\n']).map(str::trim).filter(|e| !e.is_empty()).map(str::to_lowercase).collect();
            let role = role_arg(args, "role")?;
            let i = admin::invite(st(), u(), Path(need(args, "mailbox")?.to_string()), Json(InviteRequest { emails, role })).await?.0;
            Ok(json!({"message": "Members updated", "mailbox": i.address, "members": i.members.iter().filter(|m| !m.bot)
                .map(|m| json!({"email": m.email, "role": m.role.as_str(), "invited": m.pending})).collect::<Vec<_>>(),
                "note": "Invited people get access when they first sign in to the web app with that email."}))
        }
        "set_member_role" => {
            let role = match need(args, "role")? {
                "remove" => None,
                _ => Some(role_arg(args, "role")?),
            };
            let req = RoleChange { email: need(args, "email")?.to_lowercase(), role };
            let i = admin::change_role(st(), u(), Path(need(args, "mailbox")?.to_string()), Json(req)).await?.0;
            Ok(json!({"message": "Member updated", "mailbox": i.address, "members": i.members.iter().filter(|m| !m.bot)
                .map(|m| json!({"email": m.email, "role": m.role.as_str(), "invited": m.pending})).collect::<Vec<_>>()}))
        }
        "list_users" => {
            let list = admin::users(st(), u()).await?.0;
            Ok(json!({"people": list.iter().map(|p| json!({
                "email": p.person.email, "name": p.person.name, "admin": p.is_admin, "invited": p.pending,
                "last_sign_in": p.last_login.map(crate::mcp::iso), "active_sessions": p.sessions,
                "mailboxes": to_json(&p.memberships),
            })).collect::<Vec<_>>()}))
        }
        "set_admin" => {
            let email = need(args, "email")?;
            let admin_flag = args.get("admin").and_then(Value::as_bool).ok_or_else(|| AppError::BadRequest("Missing argument: admin".into()))?;
            let id = user_id_by_email(s, email).await?;
            Ok(json!({"message": admin::update_user(st(), u(), Path(id), Json(AdminUserUpdate { is_admin: admin_flag })).await?.0.message}))
        }
        "create_bot" => {
            let mailbox = need(args, "mailbox")?;
            let req = BotCreate { name: need(args, "name")?.to_string(), role: role_arg(args, "role")?, expires_at: expiry_ms(args)? };
            let issued = bots::create(st(), u(), Path(mailbox.to_string()), Json(req)).await?.0;
            Ok(key_handover(s, &issued))
        }
        "list_bots" => {
            let filter = match arg(args, "mailbox") {
                Some(m) => Some(crate::access::inbox(&s.db, m).await?.id),
                None => None,
            };
            let ids: Vec<(uuid::Uuid,)> = sqlx::query_as("SELECT id FROM bots WHERE $1::uuid IS NULL OR inbox_id = $1 ORDER BY created_at")
                .bind(filter)
                .fetch_all(&s.db)
                .await?;
            let mut out = Vec::new();
            for (id,) in ids {
                out.push(bot_json(&bots::get(st(), u(), Path(id.to_string())).await?.0));
            }
            Ok(json!({"bots": out}))
        }
        "new_bot_key" => {
            let issued = bots::new_key(st(), u(), Path(need(args, "bot_id")?.to_string()), Json(BotKeyRequest { expires_at: expiry_ms(args)? })).await?.0;
            Ok(key_handover(s, &issued))
        }
        "delete_bot" => Ok(json!({"message": bots::delete(st(), u(), Path(need(args, "bot_id")?.to_string())).await?.0.message})),
        "sign_in_settings" => Ok(to_json(&admin::auth_settings(st(), u()).await?.0)),
        "set_sign_in_provider" => {
            let req = AuthSettingsInput {
                issuer: need(args, "issuer")?.to_string(),
                client_id: need(args, "client_id")?.to_string(),
                client_secret: arg(args, "client_secret").map(str::to_string),
            };
            let a = admin::set_pending_auth(st(), u(), Json(req)).await?.0;
            let link = adminkeys::login_link(s, user.id, "/auth/test").await?;
            Ok(json!({
                "message": "Saved. The provider answered; the settings become active after one successful test sign-in.",
                "redirect_uri_to_register": a.redirect_uri,
                "test_link": link,
                "note": format!("Open test_link in a browser within 15 minutes and sign in at the provider with a PoPosta admin's email ({}). \
                    The provider must send a verified email.", user.email),
            }))
        }
        "browser_sign_in_link" => {
            let path = arg(args, "path").unwrap_or("/admin/system");
            Ok(json!({"link": adminkeys::login_link(s, user.id, path).await?, "valid_minutes": 15, "note": "One-time link for this admin; don't share it."}))
        }
        "audit_log" => {
            let q: Query<admin::AuditQuery> = query(json!({
                "inbox": arg(args, "mailbox"),
                "limit": args.get("limit").and_then(Value::as_i64).unwrap_or(50),
                "offset": args.get("offset").and_then(Value::as_i64).unwrap_or(0),
            }))?;
            let p = admin::audit_log(s, user, &q.0).await?;
            Ok(json!({"total": p.total, "offset": p.offset, "entries": p.entries.iter().map(|e| json!({
                "at": crate::mcp::iso(e.at), "who": e.actor, "mailbox": e.inbox, "action": e.action,
                "detail": e.detail, "thread_id": e.thread_id, "via": e.via,
            })).collect::<Vec<_>>()}))
        }
        "list_admin_keys" => Ok(json!({"admin_keys": adminkeys::list(&s.db).await?})),
        "manage_admin_key" => match need(args, "action")? {
            "create" => {
                let owner = match arg(args, "owner_email") {
                    Some(e) => user_id_by_email(s, e).await?.parse().map_err(|_| AppError::NotFound("No such person".into()))?,
                    None => user.id,
                };
                let expires = expiry_ms(args)?.and_then(chrono::DateTime::from_timestamp_millis);
                let issued = adminkeys::issue(&s.db, owner, arg(args, "name").unwrap_or("Admin key"), Some(user.id), expires).await?;
                Ok(json!({
                    "key_id": issued.id, "key": issued.key,
                    "setup": mcp_setup(&s.cfg.public_url, "poposta-admin", &issued.key),
                    "note": "Shown only now. Anyone with this key is a PoPosta admin: keep it out of shared chats and repositories.",
                }))
            }
            "revoke" => Ok(json!({"message": adminkeys::revoke(&s.db, user.id, need(args, "key_id")?).await?})),
            other => Err(AppError::BadRequest(format!("Unknown action: {other}"))),
        },
        other => Err(AppError::BadRequest(format!("Unknown tool: {other}"))),
    }
}

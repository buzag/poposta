//! Admin tools of the MCP server, for bots with admin permissions: set up
//! and run a PoPosta installation from an AI assistant. Each tool calls the
//! same handler as the admin pages, so the rules (and the audit log) are the
//! same, and a bot sees only the tools its permissions allow.

use crate::auth::CurrentUser;
use crate::error::AppError;
use crate::mcp::{arg, need, query};
use crate::{admin, adminkeys, bots, health, AppState};
use axum::extract::{Path, Query, State};
use axum::Json;
use chrono::{Duration, Utc};
use poposta_api_types::*;
use serde_json::{json, Value};

pub const INSTRUCTIONS: &str = "PoPosta admin access: shared mailboxes for teams on its own mail server (Stalwart). \
    Start with server_info: it shows what is set up, what is missing and which admin permissions this key has; \
    tools/list shows only the tools it may use. Typical setup: add_domain, publish the DNS records it returns at the \
    DNS provider (check with list_domains), create_mailbox, add_members (people sign in to the web app through the \
    sign-in provider: set_sign_in_provider), then create_bot for each AI assistant, with only the access it needs \
    (for example Drafter in one mailbox); create_bot returns the key with copy-paste setup commands for Claude Code, \
    Codex and Hermes. The mailbox tools (list_threads, get_thread, create_draft...) work in the mailboxes this key \
    has a role in. Deleting things is permanent: confirm with the user first.";

/// Each admin tool and the permissions that unlock it (any one of them).
const ADMIN_TOOLS: [(&str, &[BotScope]); 25] = [
    ("server_info", &BotScope::ALL),
    ("list_domains", &[BotScope::Domains, BotScope::Mailboxes]),
    ("add_domain", &[BotScope::Domains]),
    ("delete_domain", &[BotScope::Domains]),
    ("set_catch_all", &[BotScope::Domains]),
    ("list_all_mailboxes", &[BotScope::Mailboxes]),
    ("create_mailbox", &[BotScope::Mailboxes]),
    ("update_mailbox", &[BotScope::Mailboxes]),
    ("delete_mailbox", &[BotScope::Mailboxes]),
    ("add_alias", &[BotScope::Mailboxes]),
    ("remove_alias", &[BotScope::Mailboxes]),
    ("add_members", &[BotScope::Mailboxes]),
    ("set_member_role", &[BotScope::Mailboxes]),
    ("list_users", &[BotScope::People, BotScope::Mailboxes]),
    ("set_admin", &[BotScope::Admin]),
    ("create_bot", &[BotScope::Admin]),
    ("list_bots", &[BotScope::Admin]),
    ("update_bot", &[BotScope::Admin]),
    ("new_bot_key", &[BotScope::Admin]),
    ("delete_bot", &[BotScope::Admin]),
    ("sign_in_settings", &[BotScope::Admin]),
    ("set_sign_in_provider", &[BotScope::Admin]),
    ("browser_sign_in_link", &[BotScope::Admin]),
    ("audit_log", &[BotScope::Audit]),
    ("server_health", &[BotScope::Health]),
];

pub fn is_admin_tool(name: &str) -> bool {
    ADMIN_TOOLS.iter().any(|(n, _)| *n == name)
}

/// Whether this key may use the admin tool.
pub fn allowed(user: &CurrentUser, name: &str) -> bool {
    ADMIN_TOOLS.iter().find(|(n, _)| *n == name).is_some_and(|(_, scopes)| scopes.iter().any(|s| user.may(*s)))
}

pub fn tools() -> Value {
    let mailbox = json!({"type": "string", "description": "Mailbox address (e.g. info@example.com) or slug"});
    let role = json!({"type": "string", "enum": ["viewer", "drafter", "user", "manager"],
        "description": "viewer: read; drafter: also write shared drafts; user: also send and organize; manager: also manage the mailbox's people and bots"});
    let bot_role = json!({"type": "string", "enum": ["viewer", "drafter", "user"],
        "description": "viewer: read and search; drafter: also write shared drafts (people review and send); user: also send and organize"});
    let mailbox_roles = json!({"type": "array", "description": "Chosen mailboxes and the bot's role in each (wins over all_mailboxes_role)",
        "items": {"type": "object", "properties": {"mailbox": mailbox.clone(), "role": bot_role.clone()}, "required": ["mailbox", "role"]}});
    let all_role = json!({"type": "string", "enum": ["none", "viewer", "drafter", "user"],
        "description": "A role in every mailbox, new ones included; none: only the chosen mailboxes"});
    let scopes = json!({"type": "array", "items": {"type": "string", "enum": BotScope::ALL.iter().map(|s| s.as_str()).collect::<Vec<_>>()},
        "description": "admin: everything (bots and keys too); mailboxes: set up mailboxes, aliases, members; domains: mail domains and DNS; \
            people: list, invite, sign out, remove people; health: server health and disk; audit: read the audit log"});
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
        {"name": "set_catch_all", "title": "Set a domain's catch-all mailbox",
         "description": "Mail to any address on the domain that doesn't exist (a mailbox or alias) goes to this mailbox instead of bouncing. Expect more spam: senders guess addresses. Leave mailbox out or empty to turn it off.",
         "inputSchema": {"type": "object", "properties": {"domain": {"type": "string"}, "mailbox": {"type": "string", "description": "Mailbox address, e.g. info@example.com; empty turns the catch-all off"}}, "required": ["domain"]}},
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
         "description": "Adds people by email with a role. People who never signed in get an invitation email from the mailbox (what they need to sign in), and the access applies at their first sign-in to the web app.",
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
         "description": "PoPosta admins create mailboxes and domains, manage everyone, and manage bots and API keys (they read mail only where they are members).",
         "inputSchema": {"type": "object", "properties": {"email": {"type": "string"}, "admin": {"type": "boolean"}}, "required": ["email", "admin"]}},
        {"name": "create_bot", "title": "Create a bot with a key",
         "description": "A bot is an AI assistant's access under its own name: a role in every mailbox and/or in chosen mailboxes, \
             plus admin permissions. Give it only what it needs. Returns its key (shown only now) with copy-paste setup commands \
             for Claude Code, Codex, Hermes and other MCP clients, and a prompt for the assistant.",
         "inputSchema": {"type": "object", "properties": {
             "name": {"type": "string", "description": "e.g. \"Claude for Anna\"; the bot acts under this name"},
             "mailboxes": mailbox_roles.clone(), "all_mailboxes_role": all_role.clone(), "admin_permissions": scopes.clone(),
             "expires_in_days": days,
         }, "required": ["name"]}},
        {"name": "list_bots", "title": "List bots and API keys",
         "description": "Bots with their mailbox roles, admin permissions, key prefix, expiry and last use.",
         "inputSchema": {"type": "object", "properties": {"mailbox": {"type": "string", "description": "Only bots with a role in this mailbox"}}}, "annotations": ro},
        {"name": "update_bot", "title": "Change a bot's name or access",
         "description": "Leave out what stays the same. mailboxes, when given, replaces the bot's list of chosen mailboxes.",
         "inputSchema": {"type": "object", "properties": {
             "bot_id": {"type": "string"}, "name": {"type": "string"},
             "mailboxes": mailbox_roles, "all_mailboxes_role": all_role, "admin_permissions": scopes,
         }, "required": ["bot_id"]}},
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
         "description": "A one-time link (15 minutes) that signs the PoPosta admin who made this key in to the web app for a day, even without a sign-in provider.",
         "inputSchema": {"type": "object", "properties": {"path": {"type": "string", "description": "Page to open, default /admin/system"}}}},
        {"name": "audit_log", "title": "Audit log",
         "description": "Newest first: sign-ins, sends, deletes, membership and settings changes, thread actions.",
         "inputSchema": {"type": "object", "properties": {
             "mailbox": {"type": "string", "description": "Only this mailbox"},
             "limit": {"type": "integer", "minimum": 1, "maximum": 500}, "offset": {"type": "integer", "minimum": 0},
         }}, "annotations": ro},
        {"name": "server_health", "title": "Server health",
         "description": "Without mailbox: disk space and every mailbox's size and health. With mailbox: its mail server, outgoing queue, \
             spam blocklist and DNS checks, as its users see them on the Server health page.",
         "inputSchema": {"type": "object", "properties": {"mailbox": {"type": "string", "description": "Mailbox address or slug"}}}, "annotations": ro},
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
    let setup = mcp_setup(&s.cfg.public_url, &bot_server_name(&issued.bot.name), &issued.key);
    json!({
        "bot": bot_json(&issued.bot),
        "key": issued.key,
        "setup": setup,
        "prompt_for_the_assistant": issued.prompt,
        "note": "The key is shown only now. Give the user the setup command for their client (Claude Code, Codex or Hermes); \
            the prompt tells their assistant what it may do.",
    })
}

fn bot_json(b: &BotInfo) -> Value {
    json!({
        "bot_id": b.id, "name": b.name, "access": b.summary(),
        "all_mailboxes_role": b.all_mailboxes.map(|r| r.as_str()),
        "mailboxes": b.mailboxes.iter().map(|m| json!({"mailbox": m.address, "role": m.role.as_str()})).collect::<Vec<_>>(),
        "admin_permissions": b.scopes.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
        "key_prefix": b.key.as_ref().map(|k| format!("{}…", k.prefix)),
        "expires_at": b.key.as_ref().and_then(|k| k.expires_at).map(crate::mcp::iso),
        "expired": b.key.as_ref().is_some_and(|k| k.expired),
        "last_used": b.key.as_ref().and_then(|k| k.last_used).map(crate::mcp::iso),
    })
}

/// Bot access from tool arguments; what is left out stays as in `cur`.
fn bot_access(args: &Value, cur: Option<&BotInfo>) -> Result<(Option<Role>, Vec<BotMailboxRole>, Vec<BotScope>), AppError> {
    let all = match arg(args, "all_mailboxes_role") {
        None => cur.and_then(|c| c.all_mailboxes),
        Some("none") | Some("") => None,
        Some(r) => Some(Role::parse(&r.to_lowercase()).ok_or_else(|| AppError::BadRequest(format!("Unknown role: {r}")))?),
    };
    let mailboxes = match args.get("mailboxes") {
        None | Some(Value::Null) => cur
            .map(|c| c.mailboxes.iter().map(|m| BotMailboxRole { inbox_id: m.inbox_id.clone(), role: m.role }).collect())
            .unwrap_or_default(),
        Some(Value::Array(list)) => {
            let mut out = Vec::new();
            for m in list {
                let mailbox = m["mailbox"].as_str().ok_or_else(|| AppError::BadRequest("Each mailbox needs \"mailbox\" and \"role\"".into()))?;
                out.push(BotMailboxRole { inbox_id: mailbox.to_string(), role: role_arg(m, "role")? });
            }
            out
        }
        Some(_) => return Err(AppError::BadRequest("mailboxes must be a list of {mailbox, role}".into())),
    };
    let scopes = match args.get("admin_permissions") {
        None | Some(Value::Null) => cur.map(|c| c.scopes.clone()).unwrap_or_default(),
        Some(Value::Array(list)) => list
            .iter()
            .map(|v| {
                let n = v.as_str().unwrap_or_default();
                BotScope::parse(n).ok_or_else(|| AppError::BadRequest(format!("Unknown admin permission: {n}")))
            })
            .collect::<Result<_, _>>()?,
        Some(_) => return Err(AppError::BadRequest("admin_permissions must be a list".into())),
    };
    Ok((all, mailboxes, scopes))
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
            let auth = if user.is_admin { Some(admin::auth_settings(st(), u()).await?.0) } else { None };
            let domains = if allowed(user, "list_domains") { admin::domains(st(), u()).await?.0 } else { Vec::new() };
            let mut todo = Vec::new();
            if domains.is_empty() {
                todo.push("Add your mail domain with add_domain and publish the DNS records it returns.".to_string());
            }
            if sys.inboxes == 0 {
                todo.push("Create a shared mailbox with create_mailbox.".into());
            }
            if let Some(auth) = auth.as_ref().filter(|a| a.issuer.is_empty()) {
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
                "sign_in_provider": auth.as_ref().filter(|a| !a.issuer.is_empty()).map(|a| json!({"issuer": a.issuer, "client_id": a.client_id})),
                "pending_sign_in_provider": auth.as_ref().map(|a| to_json(&a.pending)),
                "people": sys.users, "mailboxes": sys.inboxes, "messages": sys.messages, "pending_invitations": sys.pending_invites,
                "acting_as": user.name,
                "admin_permissions": user.scopes.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                "next_steps": todo,
            }))
        }
        "list_domains" => {
            let d = admin::domains(st(), u()).await?.0;
            Ok(json!({"domains": d.iter().map(|d| json!({
                "domain": d.name, "enabled": d.enabled, "plus_addressing": d.sub_addressing, "catch_all": d.catch_all,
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
        "set_catch_all" => {
            let mailbox = args.get("mailbox").and_then(Value::as_str).map(str::to_string);
            let r = admin::set_catch_all(st(), u(), Path(need(args, "domain")?.to_string()), Json(CatchAllRequest { mailbox })).await?.0;
            Ok(json!({"message": r.message}))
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
            let (all_mailboxes, mailboxes, scopes) = bot_access(args, None)?;
            let req = BotCreate { name: need(args, "name")?.to_string(), all_mailboxes, mailboxes, scopes, expires_at: expiry_ms(args)? };
            let issued = bots::create(st(), u(), Json(req)).await?.0;
            Ok(key_handover(s, &issued))
        }
        "list_bots" => {
            let filter = match arg(args, "mailbox") {
                Some(m) => Some(crate::access::inbox(&s.db, m).await?.id.to_string()),
                None => None,
            };
            let list = bots::list(st(), u()).await?.0;
            Ok(json!({"bots": list.iter()
                .filter(|b| filter.as_ref().is_none_or(|f| b.all_mailboxes.is_some() || b.mailboxes.iter().any(|m| &m.inbox_id == f)))
                .map(bot_json).collect::<Vec<_>>()}))
        }
        "update_bot" => {
            let id = need(args, "bot_id")?.to_string();
            let cur = bots::get(st(), u(), Path(id.clone())).await?.0;
            let (all_mailboxes, mailboxes, scopes) = bot_access(args, Some(&cur))?;
            let req = BotUpdate { name: arg(args, "name").unwrap_or(&cur.name).to_string(), all_mailboxes, mailboxes, scopes };
            Ok(json!({"message": "Bot updated", "bot": bot_json(&bots::update(st(), u(), Path(id), Json(req)).await?.0)}))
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
            let link = adminkeys::login_link(s, bots::admin_behind(&s.db, user).await?, "/auth/test").await?;
            Ok(json!({
                "message": "Saved. The provider answered; the settings become active after one successful test sign-in.",
                "redirect_uri_to_register": a.redirect_uri,
                "test_link": link,
                "note": "Open test_link in a browser within 15 minutes and sign in at the provider with a PoPosta admin's email. \
                    The provider must send a verified email.",
            }))
        }
        "browser_sign_in_link" => {
            let path = arg(args, "path").unwrap_or("/admin/system");
            let admin = bots::admin_behind(&s.db, user).await?;
            Ok(json!({"link": adminkeys::login_link(s, admin, path).await?, "valid_minutes": 15, "note": "One-time link for the PoPosta admin who made this key; don't share it."}))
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
        "server_health" => match arg(args, "mailbox") {
            Some(m) => Ok(to_json(&health::mailbox(st(), u(), Path(m.to_string())).await?.0)),
            None => Ok(to_json(&health::storage(st(), u()).await?.0)),
        },
        other => Err(AppError::BadRequest(format!("Unknown tool: {other}"))),
    }
}

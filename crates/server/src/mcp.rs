//! MCP (Model Context Protocol) server: POST /mcp, Streamable HTTP transport
//! answering with plain JSON (no SSE), stateless.
//!
//! Every key belongs to a bot ("Authorization: Bearer ppb_…"; older admin
//! keys "ppa_…" too). It gets the mailbox tools for the mailboxes it has a
//! role in, plus the admin tools in `mcp_admin` its admin permissions allow
//! (domains, mailboxes, people, bots, sign-in, health, audit log).
//!
//! Every tool calls the same handlers as the web app, so a key can do
//! exactly what its role allows and nothing more.

use crate::auth::CurrentUser;
use crate::error::AppError;
use crate::{actions, send, templates, threads, AppState};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use poposta_api_types::*;
use poposta_core::{display, template};
use serde_json::{json, Value};

const PROTOCOLS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

pub async fn get() -> Response {
    // No server-initiated stream: this server only answers requests.
    (StatusCode::METHOD_NOT_ALLOWED, [(axum::http::header::ALLOW, "POST")], "Use POST for MCP requests").into_response()
}

pub async fn handle(State(s): State<AppState>, user: CurrentUser, Json(body): Json<Value>) -> Response {
    if !user.is_bot {
        return AppError::Forbidden("The MCP endpoint needs a key: send \"Authorization: Bearer ppb_…\" (make one in Admin → Bots and API keys)".into())
            .into_response();
    }
    match body {
        // A batch is a handful of calls; a huge one is not a client.
        Value::Array(batch) if batch.len() > 50 => {
            AppError::BadRequest("At most 50 calls per batch".into()).into_response()
        }
        Value::Array(batch) => {
            let mut out = Vec::new();
            for msg in batch {
                if let Some(r) = one(&s, &user, msg).await {
                    out.push(r);
                }
            }
            if out.is_empty() {
                StatusCode::ACCEPTED.into_response()
            } else {
                Json(Value::Array(out)).into_response()
            }
        }
        msg => match one(&s, &user, msg).await {
            Some(r) => Json(r).into_response(),
            None => StatusCode::ACCEPTED.into_response(),
        },
    }
}

/// One JSON-RPC message; None for notifications and responses.
async fn one(s: &AppState, user: &CurrentUser, msg: Value) -> Option<Value> {
    let id = msg.get("id").cloned()?;
    let method = msg["method"].as_str().unwrap_or_default();
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or_default();
            let version = PROTOCOLS.iter().find(|v| **v == asked).copied().unwrap_or(PROTOCOLS[0]);
            let instructions = if !user.scopes.is_empty() {
                crate::mcp_admin::INSTRUCTIONS
            } else {
                "PoPosta shared mailboxes. Start with list_mailboxes to see the mailboxes and your role in each \
                    (Viewer reads; Drafter also writes shared drafts; User also sends and organizes). Replies: create_draft with \
                    reply_to_thread_id fills recipients and subject. Drafts are visible to the whole mailbox team. \
                    Templates (canned replies): list_templates, then apply_template starts a draft from one."
            };
            Ok(json!({
                "protocolVersion": version,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "poposta", "title": "PoPosta", "version": env!("CARGO_PKG_VERSION")},
                "instructions": instructions,
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => {
            let mut list = match tools() {
                Value::Array(a) => a,
                _ => Vec::new(),
            };
            if let Value::Array(a) = crate::mcp_admin::tools() {
                list.extend(a.into_iter().filter(|t| crate::mcp_admin::allowed(user, t["name"].as_str().unwrap_or_default())));
            }
            Ok(json!({"tools": list}))
        }
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default().to_string();
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let result = if crate::mcp_admin::is_admin_tool(&name) {
                if crate::mcp_admin::allowed(user, &name) {
                    crate::mcp_admin::call(s, user, &name, &args).await
                } else {
                    Err(AppError::Forbidden(format!("This key has no permission for {name}")))
                }
            } else {
                call(s, user, &name, &args).await
            };
            Ok(match result {
                Ok(v) => json!({
                    "content": [{"type": "text", "text": serde_json::to_string_pretty(&v).unwrap_or_default()}],
                    "structuredContent": v,
                    "isError": false,
                }),
                Err(e) => json!({"content": [{"type": "text", "text": message(e)}], "isError": true}),
            })
        }
        _ => Err((-32601, format!("Method not found: {method}"))),
    };
    Some(match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err((code, m)) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": m}}),
    })
}

pub(crate) fn message(e: AppError) -> String {
    match e {
        AppError::ConflictJson(v) => v["message"].as_str().unwrap_or("Conflict").to_string(),
        AppError::Db(_) | AppError::Stalwart(_) | AppError::Other(_) => {
            tracing::error!(error = %e, "mcp tool failed");
            "Something went wrong on the server. Please try again.".into()
        }
        e => e.to_string(),
    }
}

fn tools() -> Value {
    let mailbox = json!({"type": "string", "description": "Mailbox slug (e.g. \"support\") or address"});
    let thread = json!({"type": "string", "description": "Conversation id from list_threads or search_threads"});
    let template_ref = json!({"type": "string", "description": "Template id from list_templates, or its name (then mailbox is needed)"});
    let mailbox_opt = json!({"type": "string", "description": "Mailbox slug or address; needed when the template is given by name"});
    json!([
        {
            "name": "list_mailboxes",
            "title": "List mailboxes",
            "description": "The mailboxes this bot can access, with its role in each, what that role allows, unread counts and labels.",
            "inputSchema": {"type": "object", "properties": {}},
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "list_threads",
            "title": "List conversations",
            "description": "Conversations in a folder or label, newest first, 50 per page.",
            "inputSchema": {"type": "object", "properties": {
                "mailbox": {"type": "string", "description": "Mailbox slug or address, or \"all\" for every mailbox"},
                "folder": {"type": "string", "enum": ["inbox", "starred", "assigned", "sent", "drafts", "all", "spam", "trash"], "description": "Default inbox; \"assigned\" is what is assigned to you and still in the Inbox; \"all\" is All mail (archive included)"},
                "label": {"type": "string", "description": "Label name or id instead of a folder (one mailbox only)"},
                "unread_only": {"type": "boolean"},
                "cursor": {"type": "string", "description": "next_cursor from the previous page"},
            }, "required": ["mailbox"]},
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "search_threads",
            "title": "Search conversations",
            "description": "Gmail-style search: words, from:, to:, subject:, has:attachment, is:unread, label:, before:YYYY-MM-DD, after:YYYY-MM-DD.",
            "inputSchema": {"type": "object", "properties": {
                "query": {"type": "string"},
                "mailbox": {"type": "string", "description": "Mailbox slug or address; default all mailboxes"},
                "cursor": {"type": "string"},
            }, "required": ["query"]},
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "find_contacts",
            "title": "Find contacts",
            "description": "Look up people in the mailbox's address book by name or email (recipients of sent mail are added automatically). People written to most often come first.",
            "inputSchema": {"type": "object", "properties": {
                "query": {"type": "string", "description": "Part of a name or email; empty lists the most used"},
                "mailbox": {"type": "string", "description": "Mailbox slug or address; default all mailboxes"},
            }},
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "get_thread",
            "title": "Read a conversation",
            "description": "All messages of a conversation as plain text, oldest first, with its labels, assignee and shared drafts.",
            "inputSchema": {"type": "object", "properties": {
                "mailbox": mailbox, "thread_id": thread,
                "mark_read": {"type": "boolean", "description": "Mark it read for this bot (default false)"},
            }, "required": ["mailbox", "thread_id"]},
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "create_draft",
            "title": "Write a draft",
            "description": "Creates a shared draft (Drafter role or higher). With reply_to_thread_id it becomes a reply: recipients, \
                subject and threading are filled in unless given. The team sees the draft in PoPosta; someone with the User role \
                (or send_draft) sends it.",
            "inputSchema": {"type": "object", "properties": {
                "mailbox": mailbox,
                "body": {"type": "string", "description": "Plain text; blank lines separate paragraphs"},
                "body_html": {"type": "string", "description": "Rich text instead of body (sanitized)"},
                "to": {"type": "string", "description": "Comma-separated addresses"},
                "cc": {"type": "string"}, "bcc": {"type": "string"}, "subject": {"type": "string"},
                "from": {"type": "string", "description": "One of the mailbox's addresses; default the mailbox address"},
                "reply_to_thread_id": thread,
                "reply_to_message_id": {"type": "string", "description": "Message to answer; default the latest"},
                "reply_all": {"type": "boolean", "description": "For replies: everyone (default) or only the sender"},
            }, "required": ["mailbox"]},
        },
        {
            "name": "update_draft",
            "title": "Edit a draft",
            "description": "Changes the given fields of a draft this bot is editing; other fields stay.",
            "inputSchema": {"type": "object", "properties": {
                "draft_id": {"type": "string"},
                "body": {"type": "string"}, "body_html": {"type": "string"},
                "to": {"type": "string"}, "cc": {"type": "string"}, "bcc": {"type": "string"}, "subject": {"type": "string"},
            }, "required": ["draft_id"]},
        },
        {
            "name": "delete_draft",
            "title": "Discard a draft",
            "description": "Deletes a shared draft.",
            "inputSchema": {"type": "object", "properties": {"draft_id": {"type": "string"}}, "required": ["draft_id"]},
            "annotations": {"destructiveHint": true},
        },
        {
            "name": "send_draft",
            "title": "Send a draft",
            "description": "Sends a draft (User role). The message goes out after a 6 second hold.",
            "inputSchema": {"type": "object", "properties": {
                "draft_id": {"type": "string"},
                "archive": {"type": "boolean", "description": "Also archive the conversation"},
            }, "required": ["draft_id"]},
            "annotations": {"destructiveHint": true, "openWorldHint": true},
        },
        {
            "name": "list_templates",
            "title": "List templates",
            "description": "The mailbox's templates (canned messages): the team's, which everyone in the mailbox sees, and this bot's \
                personal ones. Each with its id, name, subject and the start of its text.",
            "inputSchema": {"type": "object", "properties": {"mailbox": mailbox}, "required": ["mailbox"]},
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "get_template",
            "title": "Read a template",
            "description": "One template with its whole text (plain text and HTML).",
            "inputSchema": {"type": "object", "properties": {
                "template": template_ref, "mailbox": mailbox_opt,
            }, "required": ["template"]},
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "create_template",
            "title": "Save a template",
            "description": "Saves a new template in a mailbox. Team templates (the default) need the User role and the whole \
                team sees them; personal ones only this bot. Templates carry no signature.",
            "inputSchema": {"type": "object", "properties": {
                "mailbox": mailbox,
                "name": {"type": "string", "description": "Shown in the Templates menu; unique in the mailbox"},
                "subject": {"type": "string", "description": "Used when a message has no subject yet (optional)"},
                "body": {"type": "string", "description": "Plain text; blank lines separate paragraphs"},
                "body_html": {"type": "string", "description": "Rich text instead of body (sanitized)"},
                "personal": {"type": "boolean", "description": "Only for this bot (default false: the team's)"},
            }, "required": ["mailbox", "name"]},
        },
        {
            "name": "update_template",
            "title": "Edit a template",
            "description": "Renames a template or changes its subject or text; fields not given stay. Team templates need the User role.",
            "inputSchema": {"type": "object", "properties": {
                "template": template_ref, "mailbox": mailbox_opt,
                "name": {"type": "string", "description": "New name"},
                "subject": {"type": "string", "description": "New subject; empty string removes it"},
                "body": {"type": "string"}, "body_html": {"type": "string"},
            }, "required": ["template"]},
        },
        {
            "name": "delete_template",
            "title": "Delete a template",
            "description": "Deletes a template for good. Team templates need the User role.",
            "inputSchema": {"type": "object", "properties": {"template": template_ref, "mailbox": mailbox_opt}, "required": ["template"]},
            "annotations": {"destructiveHint": true},
        },
        {
            "name": "apply_template",
            "title": "Write a draft from a template",
            "description": "Creates a shared draft (Drafter role or higher) whose text is the template. The template's subject \
                is used unless subject is given or it is a reply (replies keep \"Re: …\"). With reply_to_thread_id it answers \
                that conversation: recipients and threading are filled in, as with create_draft. Edit the result with update_draft.",
            "inputSchema": {"type": "object", "properties": {
                "template": template_ref,
                "mailbox": {"type": "string", "description": "Mailbox slug or address; default the template's mailbox"},
                "to": {"type": "string", "description": "Comma-separated addresses"},
                "cc": {"type": "string"}, "bcc": {"type": "string"},
                "subject": {"type": "string", "description": "Instead of the template's subject"},
                "from": {"type": "string", "description": "One of the mailbox's addresses; default the mailbox address"},
                "reply_to_thread_id": thread,
                "reply_to_message_id": {"type": "string", "description": "Message to answer; default the latest"},
                "reply_all": {"type": "boolean", "description": "For replies: everyone (default) or only the sender"},
            }, "required": ["template"]},
        },
        {
            "name": "update_thread",
            "title": "Organize a conversation",
            "description": "read/unread work with any role; everything else needs the User role.",
            "inputSchema": {"type": "object", "properties": {
                "mailbox": mailbox, "thread_id": thread,
                "action": {"type": "string", "enum": ["read", "unread", "archive", "move_to_inbox", "trash", "untrash", "spam", "not_spam", "star", "unstar", "add_label", "remove_label", "assign", "unassign"]},
                "label": {"type": "string", "description": "Label name or id, for add_label / remove_label"},
                "assignee": {"type": "string", "description": "Member's email, for assign"},
            }, "required": ["mailbox", "thread_id", "action"]},
        },
    ])
}

type ToolResult = Result<Value, AppError>;

pub(crate) fn arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty())
}

pub(crate) fn need<'a>(args: &'a Value, key: &str) -> Result<&'a str, AppError> {
    arg(args, key).ok_or_else(|| AppError::BadRequest(format!("Missing argument: {key}")))
}

pub(crate) fn query<T: serde::de::DeserializeOwned>(v: Value) -> Result<Query<T>, AppError> {
    serde_json::from_value(v).map(Query).map_err(|e| AppError::BadRequest(e.to_string()))
}

/// Plain text -> paragraphs for the rich-text body.
fn text_to_html(t: &str) -> String {
    t.replace("\r\n", "\n")
        .split("\n\n")
        .filter(|p| !p.trim().is_empty())
        .map(|p| format!("<p>{}</p>", display::escape_html(p.trim()).replace('\n', "<br>")))
        .collect()
}

fn body_of(args: &Value) -> Option<String> {
    arg(args, "body_html").map(str::to_string).or_else(|| args.get("body").and_then(Value::as_str).map(text_to_html))
}

fn slim_thread(t: &ThreadSummary) -> Value {
    json!({
        "mailbox": t.inbox_slug, "thread_id": t.thread_id, "subject": t.subject, "snippet": t.snippet,
        "participants": t.senders, "messages": t.message_count, "latest_at": iso(t.latest_at),
        "unread": t.unread, "starred": t.starred, "in_inbox": t.in_inbox, "labels": t.labels,
        "has_attachment": t.has_attachment, "assignee": t.assignee.as_ref().map(|p| &p.email),
        // needs_reply | no_reply_needed | automatic | bounce | report
        "badge": t.badge,
        "deleted_automatically_at": t.deletes_at.map(iso),
    })
}

fn page(p: ThreadPage) -> Value {
    json!({"threads": p.threads.iter().map(slim_thread).collect::<Vec<_>>(), "total": p.total, "next_cursor": p.next_cursor})
}

pub(crate) fn iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).map(|t| t.to_rfc3339()).unwrap_or_default()
}

fn addr_list(v: &[Address]) -> Vec<String> {
    v.iter().map(|a| match &a.name {
        Some(n) if !n.is_empty() => format!("{n} <{}>", a.email),
        _ => a.email.clone(),
    }).collect()
}

fn draft_json(d: &DraftInfo) -> Value {
    json!({
        "draft_id": d.id, "thread_id": d.thread_id, "editor": d.editor.email, "from": d.from_address,
        "to": d.to, "cc": d.cc, "bcc": d.bcc, "subject": d.subject,
        "body": display::html_to_text(&d.body), "updated_at": iso(d.updated_at),
    })
}

fn input_of(d: &DraftInfo) -> DraftInput {
    DraftInput {
        inbox_id: d.inbox_id.clone(),
        thread_id: d.thread_id.clone(),
        in_reply_to: d.in_reply_to.clone(),
        from_address: d.from_address.clone(),
        to: d.to.clone(),
        cc: d.cc.clone(),
        bcc: d.bcc.clone(),
        subject: d.subject.clone(),
        body: d.body.clone(),
        attachments: d.attachments.clone(),
    }
}

async fn detail(s: &AppState, user: &CurrentUser, mailbox: &str, thread: &str, read: bool) -> Result<ThreadDetail, AppError> {
    Ok(threads::detail(State(s.clone()), user.clone(), Path((mailbox.to_string(), thread.to_string())), query(json!({"read": read}))?).await?.0)
}

/// A new draft's fields from the tool arguments: for a reply, recipients,
/// subject and threading from the conversation; then whatever was given.
async fn draft_input(s: &AppState, user: &CurrentUser, mailbox: &str, args: &Value) -> Result<DraftInput, AppError> {
    let inbox = crate::access::inbox(&s.db, mailbox).await?;
    let mut input = DraftInput { inbox_id: inbox.id.to_string(), ..Default::default() };
    if let Some(thread) = arg(args, "reply_to_thread_id") {
        let d = detail(s, user, mailbox, thread, false).await?;
        let target = match arg(args, "reply_to_message_id") {
            Some(mid) => d.messages.iter().find(|m| m.id == mid).ok_or_else(|| AppError::NotFound("Message not found in this conversation".into()))?,
            None => d.messages.iter().rev().find(|m| !m.is_draft).ok_or_else(|| AppError::NotFound("The conversation has no messages".into()))?,
        };
        let all = args.get("reply_all").and_then(Value::as_bool).unwrap_or(true);
        let r = match all {
            true if !target.reply_all.from_address.is_empty() => target.reply_all.clone(),
            false if !target.reply_sender.from_address.is_empty() => target.reply_sender.clone(),
            true => d.reply_all.clone(),
            false => d.reply_sender.clone(),
        };
        input.thread_id = Some(d.thread_id.clone());
        input.in_reply_to = r.in_reply_to.clone().or_else(|| Some(target.id.clone()));
        input.from_address = r.from_address.clone();
        input.to = r.to.join(", ");
        input.cc = r.cc.join(", ");
        input.subject = r.subject.clone();
    }
    if let Some(v) = arg(args, "from") { input.from_address = v.to_string(); }
    if let Some(v) = arg(args, "to") { input.to = v.to_string(); }
    if let Some(v) = arg(args, "cc") { input.cc = v.to_string(); }
    if let Some(v) = arg(args, "bcc") { input.bcc = v.to_string(); }
    if let Some(v) = arg(args, "subject") { input.subject = v.to_string(); }
    Ok(input)
}

/// A template by id, or by name in the given mailbox.
async fn find_template(s: &AppState, user: &CurrentUser, args: &Value) -> Result<TemplateInfo, AppError> {
    let reference = need(args, "template")?;
    if uuid::Uuid::parse_str(reference).is_ok() {
        return templates::get_one(&s.db, user, reference).await;
    }
    let mailbox = arg(args, "mailbox").ok_or_else(|| AppError::BadRequest("Give the mailbox too, or the template_id".into()))?;
    let mut list = templates::list_for(&s.db, user, mailbox).await?;
    let keys: Vec<(String, String, bool)> = list.iter().map(|t| (t.id.clone(), t.name.clone(), t.personal)).collect();
    let id = template::pick(&keys, reference).map_err(AppError::NotFound)?.0.clone();
    let i = list.iter().position(|t| t.id == id).unwrap_or_default();
    Ok(list.swap_remove(i))
}

fn template_json(t: &TemplateInfo, full: bool) -> Value {
    let text = display::html_to_text(&t.body);
    let mut v = json!({
        "template_id": t.id, "name": t.name, "personal": t.personal, "subject": t.subject, "can_edit": t.can_edit,
        "updated_at": iso(t.updated_at), "updated_by": t.updated_by.as_ref().map(|p| &p.email),
    });
    if full {
        v["body"] = json!(text);
        v["body_html"] = json!(t.body);
    } else {
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut preview: String = flat.chars().take(160).collect();
        if preview.len() < flat.len() {
            preview.push('…');
        }
        v["preview"] = json!(preview);
    }
    v
}

async fn call(s: &AppState, user: &CurrentUser, name: &str, args: &Value) -> ToolResult {
    let st = || State(s.clone());
    match name {
        "list_mailboxes" => {
            let me = threads::me(st(), user.clone()).await?.0;
            Ok(json!({
                "bot": me.user.name,
                "mailboxes": me.inboxes.iter().map(|i| json!({
                    "mailbox": i.slug, "address": i.address, "name": i.display_name,
                    "aliases": i.aliases.iter().map(|a| &a.address).collect::<Vec<_>>(),
                    "role": i.role.as_str(), "can_draft": i.role.can_draft(), "can_send": i.role.can_send(),
                    "can_organize": i.role.can_organize(), "unread": i.counts.inbox_unread,
                    "labels": i.labels.iter().map(|l| json!({"id": l.id, "name": l.name})).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
            }))
        }
        "list_threads" => {
            let q = query(json!({
                "inbox": need(args, "mailbox")?, "folder": arg(args, "folder"), "label": arg(args, "label"),
                "unread": args.get("unread_only").and_then(Value::as_bool).filter(|u| *u), "cursor": arg(args, "cursor"),
            }))?;
            Ok(page(threads::list(st(), user.clone(), q).await?.0))
        }
        "search_threads" => {
            let q = query(json!({"q": need(args, "query")?, "inbox": arg(args, "mailbox"), "cursor": arg(args, "cursor")}))?;
            Ok(page(threads::search(st(), user.clone(), q).await?.0))
        }
        "find_contacts" => {
            let q = crate::contacts::ContactQuery {
                inbox: arg(args, "mailbox").map(str::to_string),
                q: arg(args, "query").map(str::to_string),
                suggest: true,
                limit: Some(20),
                kind: None,
            };
            let found = crate::contacts::find(&s.db, user, q).await?;
            Ok(json!({"contacts": found.iter().map(|c| json!({
                "name": c.name, "email": c.email, "recipient": c.recipient(), "mailbox": c.inbox_slug, "times_written_to": c.use_count,
            })).collect::<Vec<_>>()}))
        }
        "get_thread" => {
            let read = args.get("mark_read").and_then(Value::as_bool).unwrap_or(false);
            let d = detail(s, user, need(args, "mailbox")?, need(args, "thread_id")?, read).await?;
            Ok(json!({
                "mailbox": d.inbox_slug, "thread_id": d.thread_id, "subject": d.subject, "labels": d.labels,
                "in_inbox": d.in_inbox, "starred": d.starred, "assignee": d.assignee.as_ref().map(|p| &p.email),
                "messages": d.messages.iter().map(|m| json!({
                    "message_id": m.id, "from": addr_list(std::slice::from_ref(&m.from)).join(""), "to": addr_list(&m.to),
                    "cc": addr_list(&m.cc), "date": iso(m.received_at), "subject": m.subject, "text": m.text,
                    "attachments": m.attachments.iter().map(|a| json!({"name": a.name, "type": a.mime_type, "size": a.size})).collect::<Vec<_>>(),
                    "sent_by_team": m.is_sent, "sent_by": m.sent_by.as_ref().map(|p| &p.email),
                })).collect::<Vec<_>>(),
                "drafts": d.drafts.iter().map(draft_json).collect::<Vec<_>>(),
            }))
        }
        "create_draft" => {
            let mut input = draft_input(s, user, need(args, "mailbox")?, args).await?;
            input.body = body_of(args).unwrap_or_default();
            let d = send::create_draft(st(), user.clone(), Json(input)).await?.0;
            Ok(draft_json(&d))
        }
        "update_draft" => {
            let id = need(args, "draft_id")?.to_string();
            let cur = send::get_draft(st(), user.clone(), Path(id.clone())).await?.0;
            let mut input = input_of(&cur);
            if let Some(v) = args.get("to").and_then(Value::as_str) { input.to = v.to_string(); }
            if let Some(v) = args.get("cc").and_then(Value::as_str) { input.cc = v.to_string(); }
            if let Some(v) = args.get("bcc").and_then(Value::as_str) { input.bcc = v.to_string(); }
            if let Some(v) = args.get("subject").and_then(Value::as_str) { input.subject = v.to_string(); }
            if let Some(b) = body_of(args) { input.body = b; }
            let d = send::save_draft(st(), user.clone(), Path(id), Json(input)).await?.0;
            Ok(draft_json(&d))
        }
        "delete_draft" => {
            let r = send::delete_draft(st(), user.clone(), Path(need(args, "draft_id")?.to_string())).await?.0;
            Ok(json!({"message": r.message}))
        }
        "send_draft" => {
            let id = need(args, "draft_id")?.to_string();
            let cur = send::get_draft(st(), user.clone(), Path(id.clone())).await?.0;
            let req = SendRequest {
                draft: input_of(&cur),
                draft_id: Some(id),
                archive: args.get("archive").and_then(Value::as_bool).unwrap_or(false),
                seen_latest: None,
                force: false,
            };
            let acc = send::send(st(), user.clone(), Json(req)).await?.0;
            Ok(json!({"message": "Sending", "pending_id": acc.pending_id, "send_at": iso(acc.send_at)}))
        }
        "list_templates" => {
            let list = templates::list_for(&s.db, user, need(args, "mailbox")?).await?;
            Ok(json!({"templates": list.iter().map(|t| template_json(t, false)).collect::<Vec<_>>()}))
        }
        "get_template" => Ok(template_json(&find_template(s, user, args).await?, true)),
        "create_template" => {
            let req = TemplateInput {
                name: need(args, "name")?.to_string(),
                subject: arg(args, "subject").unwrap_or_default().to_string(),
                body: body_of(args).unwrap_or_default(),
                personal: args.get("personal").and_then(Value::as_bool).unwrap_or(false),
            };
            Ok(template_json(&templates::create_in(&s.db, user, need(args, "mailbox")?, req).await?, true))
        }
        "update_template" => {
            let t = find_template(s, user, args).await?;
            let req = TemplateUpdate {
                name: arg(args, "name").map(str::to_string),
                subject: args.get("subject").and_then(Value::as_str).map(str::to_string),
                body: body_of(args),
            };
            Ok(template_json(&templates::update_one(&s.db, user, &t.id, req).await?, true))
        }
        "delete_template" => {
            let t = find_template(s, user, args).await?;
            Ok(json!({"message": templates::delete_one(&s.db, user, &t.id).await?.message}))
        }
        "apply_template" => {
            let t = find_template(s, user, args).await?;
            let mailbox = match arg(args, "mailbox") {
                Some(m) => {
                    if crate::access::inbox(&s.db, m).await?.id.to_string() != t.inbox_id {
                        return Err(AppError::BadRequest("That template belongs to another mailbox".into()));
                    }
                    m.to_string()
                }
                None => t.inbox_id.clone(),
            };
            let mut input = draft_input(s, user, &mailbox, args).await?;
            if let Some(subject) = template::subject_to_fill(&input.subject, &t.subject) {
                input.subject = subject;
            }
            input.body = t.body.clone();
            let d = send::create_draft(st(), user.clone(), Json(input)).await?.0;
            Ok(json!({"template": t.name, "draft": draft_json(&d)}))
        }
        "update_thread" => {
            let mailbox = need(args, "mailbox")?;
            // Membership first: the label and assignee lookups below would
            // otherwise tell anyone what exists in a mailbox they can't see.
            let (inbox, _) = crate::access::require(&s.db, &user, mailbox, poposta_api_types::Role::Viewer).await?;
            let label_id = |name: &str| {
                let db = s.db.clone();
                let name = name.to_string();
                let inbox_id = inbox.id;
                async move {
                    let r: Option<(String,)> = sqlx::query_as(
                        "SELECT mailbox_id FROM mailboxes WHERE inbox_id = $1 AND role IS NULL AND (mailbox_id = $2 OR lower(name) = lower($2))",
                    )
                    .bind(inbox_id)
                    .bind(&name)
                    .fetch_optional(&db)
                    .await?;
                    r.map(|r| r.0).ok_or_else(|| AppError::NotFound(format!("No label \"{name}\" in this mailbox")))
                }
            };
            let action = match need(args, "action")? {
                "read" => ThreadAction::Read,
                "unread" => ThreadAction::Unread,
                "archive" => ThreadAction::Archive,
                "move_to_inbox" => ThreadAction::MoveToInbox,
                "trash" => ThreadAction::Trash,
                "untrash" => ThreadAction::Untrash,
                "spam" => ThreadAction::Spam,
                "not_spam" => ThreadAction::NotSpam,
                "star" => ThreadAction::Star,
                "unstar" => ThreadAction::Unstar,
                "add_label" => ThreadAction::AddLabel { label_id: label_id(need(args, "label")?).await? },
                "remove_label" => ThreadAction::RemoveLabel { label_id: label_id(need(args, "label")?).await? },
                "unassign" => ThreadAction::Assign { assignee_id: None },
                "assign" => {
                    let email = need(args, "assignee")?.to_lowercase();
                    let r: Option<(uuid::Uuid,)> = sqlx::query_as(
                        "SELECT u.id FROM users u JOIN memberships m ON m.principal_id = u.id WHERE lower(u.email) = $1 AND m.inbox_id = $2",
                    )
                    .bind(&email)
                    .bind(inbox.id)
                    .fetch_optional(&s.db)
                    .await?;
                    let id = r.ok_or_else(|| AppError::NotFound(format!("{email} is not a member of this mailbox")))?.0;
                    ThreadAction::Assign { assignee_id: Some(id.to_string()) }
                }
                other => return Err(AppError::BadRequest(format!("Unknown action: {other}"))),
            };
            let req = ActionRequest { inbox_id: inbox.id.to_string(), thread_ids: vec![need(args, "thread_id")?.to_string()], action };
            let r = actions::apply(st(), user.clone(), Json(req)).await?.0;
            Ok(json!({"message": r.message}))
        }
        other => Err(AppError::BadRequest(format!("Unknown tool: {other}"))),
    }
}

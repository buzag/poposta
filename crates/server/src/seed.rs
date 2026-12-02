//! `poposta-server seed`: dev data matching the PoPosta prototype. Creates
//! three inboxes through the normal provisioning path, labels, signatures,
//! invites for the dev users and a set of conversations. Safe to re-run.

use crate::access;
use crate::admin::provision_inbox;
use crate::config::Config;
use chrono::{Duration, Utc};
use poposta_api_types::{CreateInboxRequest, Role};
use poposta_stalwart::{list, s, Stalwart};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

const DOMAIN: &str = "studionorth.test";

struct Msg {
    from: (&'static str, &'static str),
    subject: &'static str,
    body: &'static str,
    ago_minutes: i64,
    label: Option<&'static str>,
    starred: bool,
    archived: bool,
}

const fn m(from: (&'static str, &'static str), subject: &'static str, body: &'static str, ago_minutes: i64, label: Option<&'static str>) -> Msg {
    Msg { from, subject, body, ago_minutes, label, starred: false, archived: false }
}

pub async fn run(db: &PgPool, st: &Stalwart, cfg: &Config) -> anyhow::Result<()> {
    let _ = cfg;
    let inboxes = [
        ("hello", "Studio North", "Formal EN", "Best regards,\n{{name}}\n{{inbox}} · {{email}}"),
        ("support", "Customer Support", "Support team", "Thanks,\n{{name}} — {{inbox}}"),
        ("billing", "Finance & Billing", "Billing", "Kind regards,\n{{name}}\nFinance & Billing, Studio North"),
    ];
    let mut rows = HashMap::new();
    for (local, name, sig_name, sig) in inboxes {
        let address = format!("{local}@{DOMAIN}");
        let row = match access::inbox(db, &address).await {
            Ok(r) => r,
            Err(_) => {
                println!("creating inbox {address}");
                provision_inbox(
                    db,
                    st,
                    &CreateInboxRequest {
                        local_part: local.into(),
                        domain: DOMAIN.into(),
                        display_name: name.into(),
                        signature_name: sig_name.into(),
                        signature_body: sig.into(),
                    },
                    None,
                )
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?
            }
        };
        rows.insert(local, row);
    }
    // A second, short signature for the main inbox.
    let hello = &rows["hello"];
    let has_short: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM signatures WHERE inbox_id = $1 AND name = 'Short'")
        .bind(hello.id)
        .fetch_optional(db)
        .await?;
    if has_short.is_none() {
        sqlx::query("INSERT INTO signatures (id, inbox_id, name, body_html) VALUES ($1, $2, 'Short', '— {{name}}')")
            .bind(Uuid::new_v4())
            .bind(hello.id)
            .execute(db)
            .await?;
    }
    // An alias for the From picker.
    if access::aliases(db, hello.id).await.unwrap_or_default().is_empty() {
        let alias = format!("team@{DOMAIN}");
        st.set_group_aliases(&hello.stalwart_principal_id, std::slice::from_ref(&alias)).await?;
        sqlx::query("INSERT INTO inbox_aliases (inbox_id, address) VALUES ($1, $2) ON CONFLICT DO NOTHING")
            .bind(hello.id)
            .bind(&alias)
            .execute(db)
            .await?;
    }

    // Invites become memberships when each dev user first signs in.
    let invites: &[(&str, &str, Role)] = &[
        ("admin@example.com", "hello", Role::Manager),
        ("admin@example.com", "support", Role::Manager),
        ("admin@example.com", "billing", Role::Manager),
        ("judit@example.com", "hello", Role::Agent),
        ("judit@example.com", "support", Role::Agent),
        ("judit@example.com", "billing", Role::Agent),
        ("szabi@example.com", "hello", Role::Agent),
        ("szabi@example.com", "support", Role::Agent),
        ("szabi@example.com", "billing", Role::Agent),
        ("sophie@studionorth.test", "hello", Role::Agent),
        ("sophie@studionorth.test", "support", Role::Agent),
        ("jamie@studionorth.test", "hello", Role::Agent),
        ("jamie@studionorth.test", "billing", Role::Viewer),
        ("taylor@studionorth.test", "hello", Role::Viewer),
    ];
    for (email, inbox, role) in invites {
        let inbox = &rows[inbox];
        let user: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM users WHERE lower(email) = $1").bind(email).fetch_optional(db).await?;
        match user {
            Some((uid,)) => {
                sqlx::query("INSERT INTO memberships (principal_id, inbox_id, role) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING")
                    .bind(uid)
                    .bind(inbox.id)
                    .bind(role.as_str())
                    .execute(db)
                    .await?;
            }
            None => {
                sqlx::query(
                    "INSERT INTO invites (email, inbox_id, role, expires_at) VALUES ($1, $2, $3, now() + interval '30 days')
                     ON CONFLICT (email, inbox_id) DO UPDATE SET role = EXCLUDED.role, expires_at = EXCLUDED.expires_at",
                )
                .bind(email)
                .bind(inbox.id)
                .bind(role.as_str())
                .execute(db)
                .await?;
            }
        }
    }

    // Wait for the group accounts to show up in the service session.
    let mut accounts = HashMap::new();
    for _ in 0..20 {
        let acc = st.service_accounts().await?;
        for (local, row) in &rows {
            if let Some(a) = acc.iter().find(|a| a.name.eq_ignore_ascii_case(&row.address)) {
                accounts.insert(*local, a.id.clone());
            }
        }
        if accounts.len() == rows.len() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    for (local, row) in &rows {
        if let Some(a) = accounts.get(local) {
            sqlx::query("UPDATE inboxes SET stalwart_account_id = $2 WHERE id = $1").bind(row.id).bind(a).execute(db).await?;
        }
    }

    seed_mail(
        db,
        st,
        &rows["hello"],
        &accounts["hello"],
        &[("Clients", 0), ("Active projects", 1), ("Finance", 2), ("Internal", 3)],
        hello_messages(),
        true,
    )
    .await?;
    seed_mail(
        db,
        st,
        &rows["support"],
        &accounts["support"],
        &[("Onboarding", 0), ("Bugs", 3)],
        vec![
            m(("Priya Nair", "priya@brightloop.example"), "Account access for a new teammate",
              "Hi team,\n\nCan you help me invite a new teammate to our workspace? She starts on Monday and needs access to the shared project folders.\n\nThanks,\nPriya", 25, Some("Onboarding")),
            m(("Marcus Lee", "marcus@fernhill.example"), "Question about the client portal",
              "Hello,\n\nWhere can I see the latest files shared with our team? The portal link from last week returns an empty folder.\n\nBest,\nMarcus", 190, Some("Bugs")),
        ],
        false,
    )
    .await?;
    seed_mail(
        db,
        st,
        &rows["billing"],
        &accounts["billing"],
        &[("Invoices", 2), ("Payments", 0)],
        vec![
            m(("Accounts Payable", "ap@fernhill.example"), "December payment confirmation",
              "Hello,\n\nThe December transfer cleared this morning. Remittance advice is below for your records.\n\nRegards,\nAccounts Payable", 55, Some("Payments")),
            m(("Nina Okafor", "nina.okafor@example.com"), "Billing details for the next renewal",
              "Hi,\n\nCould you update the billing address on our next invoice? We moved offices in November.\n\nThanks,\nNina", 60 * 26, Some("Invoices")),
        ],
        false,
    )
    .await?;
    println!("seed complete");
    Ok(())
}

fn hello_messages() -> Vec<Msg> {
    let mut v = vec![
        m(("Sam Brooks", "sam.brooks@example.com"), "December deliverables",
          "Hi all,\n\nHere's the updated timeline for the December launch. Please take a look before our planning call on Thursday — the main change is that QA moves up by two days.\n\nSam", 66, Some("Active projects")),
        m(("Nina Okafor", "nina.okafor@example.com"), "Invoice #1042 received",
          "Hello,\n\nConfirming that we received the invoice. It's been passed along to our finance team and should be paid within 14 days.\n\nBest,\nNina", 104, Some("Finance")),
        m(("Oliver Reed", "oliver.reed@example.com"), "Brand assets for the spring campaign",
          "Hi Studio North,\n\nThe latest files are ready for review. Let me know if you need alternate sizes for social.\n\nOliver", 137, Some("Clients")),
        m(("Sophie Chen", "sophie.chen@example.com"), "Notes from Monday's standup",
          "I've pulled together the action items and owners. Please add anything I missed before Friday.\n\n— Sophie", 60 * 24 + 20, Some("Internal")),
        m(("Lena Fischer", "lena.fischer@example.com"), "Intro to the product team",
          "Hi,\n\nI'd love to introduce you to the people leading our product work this quarter. Would a 30-minute call next week work?\n\nLena", 60 * 25, Some("Clients")),
        m(("Daniel Kim", "daniel.kim@example.com"), "Q1 planning workshop",
          "Does Thursday afternoon work for the workshop? I've reserved an hour for it in the big meeting room.\n\nDaniel", 60 * 26, Some("Active projects")),
        m(("Ari Williams", "ari.williams@example.com"), "Updated statement of work",
          "Legal has signed off on the updated scope. I'll send the final copy this afternoon.\n\nAri", 60 * 48, Some("Clients")),
        m(("Jamie Rivera", "jamie.rivera@example.com"), "November expense summary",
          "The reconciled summary is ready for our monthly close. Totals are attached in the shared sheet.\n\nJamie", 60 * 49, Some("Finance")),
        m(("Lena Fischer", "lena.fischer@example.com"), "October project recap",
          "Thanks again for your help closing out the project. The team loved the final presentation.\n\nLena", 60 * 24 * 7, Some("Clients")),
    ];
    v[0].starred = true;
    v[4].starred = true;
    v[8].archived = true;
    v
}

async fn mailbox_ids(st: &Stalwart, account: &str, labels: &[(&str, i32)], db: &PgPool, inbox: Uuid) -> anyhow::Result<HashMap<String, String>> {
    let r = st.jmap(vec![json!(["Mailbox/get", {"accountId": account, "properties": ["name", "role"]}, "0"])]).await?;
    let mut by_name: HashMap<String, String> = HashMap::new();
    for b in list(r.get("0")?) {
        let key = b["role"].as_str().map(|r| format!("role:{r}")).unwrap_or_else(|| s(&b["name"]));
        by_name.insert(key, s(&b["id"]));
    }
    let mut create = Map::new();
    if !by_name.contains_key("role:archive") {
        create.insert("role:archive".into(), json!({"name": "Archive", "role": "archive"}));
    }
    for (l, _) in labels {
        if !by_name.contains_key(*l) {
            create.insert(l.to_string(), json!({"name": l}));
        }
    }
    if !create.is_empty() {
        let r = st.jmap(vec![json!(["Mailbox/set", {"accountId": account, "create": Value::Object(create)}, "0"])]).await?;
        if let Some(c) = r.set_ok("0")?["created"].as_object() {
            for (k, v) in c {
                by_name.insert(k.clone(), s(&v["id"]));
            }
        }
    }
    for (l, color) in labels {
        sqlx::query("INSERT INTO label_colors (inbox_id, label_id, color) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING")
            .bind(inbox)
            .bind(&by_name[*l])
            .bind(color)
            .execute(db)
            .await?;
    }
    Ok(by_name)
}

fn email_json(
    boxes: Vec<&String>,
    from: Value,
    to: Value,
    cc: Option<Value>,
    subject: &str,
    body: &str,
    at: chrono::DateTime<Utc>,
    mid: &str,
    reply_to_mid: Option<&str>,
    starred: bool,
) -> Value {
    let mb: Map<String, Value> = boxes.into_iter().map(|b| (b.clone(), Value::Bool(true))).collect();
    let mut kw = Map::new();
    if starred {
        kw.insert("$flagged".into(), Value::Bool(true));
    }
    let mut e = json!({
        "mailboxIds": mb, "keywords": kw, "from": [from], "to": [to], "subject": subject,
        "receivedAt": at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "sentAt": at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "messageId": [mid],
        "bodyValues": {"t": {"value": body}}, "textBody": [{"partId": "t", "type": "text/plain"}]
    });
    if let Some(cc) = cc {
        e["cc"] = json!([cc]);
    }
    if let Some(r) = reply_to_mid {
        e["inReplyTo"] = json!([r]);
        e["references"] = json!([r]);
    }
    e
}

async fn seed_mail(
    db: &PgPool,
    st: &Stalwart,
    inbox: &access::InboxRow,
    account: &str,
    labels: &[(&str, i32)],
    msgs: Vec<Msg>,
    with_thread: bool,
) -> anyhow::Result<()> {
    let ids = mailbox_ids(st, account, labels, db, inbox.id).await?;
    let r = st.jmap(vec![json!(["Email/query", {"accountId": account, "limit": 1}, "0"])]).await?;
    if r.get("0")?["ids"].as_array().is_some_and(|a| !a.is_empty()) {
        println!("{} already has mail; skipping", inbox.address);
        return Ok(());
    }
    let now = Utc::now();
    let me = json!({"name": inbox.display_name, "email": inbox.address});
    let mut create = Map::new();
    for (i, msg) in msgs.iter().enumerate() {
        let mut boxes = vec![if msg.archived { &ids["role:archive"] } else { &ids["role:inbox"] }];
        if let Some(l) = msg.label {
            boxes.push(&ids[l]);
        }
        let from = json!({"name": msg.from.0, "email": msg.from.1});
        create.insert(
            format!("m{i}"),
            email_json(boxes, from, me.clone(), None, msg.subject, msg.body, now - Duration::minutes(msg.ago_minutes),
                       &format!("seed-{}-{i}@{}", inbox.slug, DOMAIN), None, msg.starred),
        );
    }
    if with_thread {
        // A two-message conversation: our proposal (Sent) and Maya's reply.
        let maya = json!({"name": "Maya Patel", "email": "maya.patel@example.com"});
        let oliver = json!({"name": "Oliver Reed", "email": "oliver.reed@example.com"});
        let first = format!("seed-proposal@{DOMAIN}");
        create.insert(
            "p0".into(),
            email_json(vec![&ids["role:sent"], &ids["Clients"]], me.clone(), maya.clone(), Some(oliver.clone()),
                       "Website refresh proposal",
                       "Hi Maya,\n\nI've attached the website refresh proposal for your review. Oliver is copied in so we can coordinate a kickoff once you've had a chance to look it over.\n\nBest,\nAlex",
                       now - Duration::hours(20), &first, None, false),
        );
        create.insert(
            "p1".into(),
            email_json(vec![&ids["role:inbox"], &ids["Clients"]], maya, me.clone(), Some(oliver),
                       "Re: Website refresh proposal",
                       "Thanks for sending this over! We reviewed the proposal and would love to move forward. Could we schedule a kickoff next week?\n\nMaya",
                       now - Duration::minutes(40), &format!("seed-proposal-re@{DOMAIN}"), Some(&first), false),
        );
        create.insert(
            "s0".into(),
            email_json(vec![&ids["role:sent"], &ids["Active projects"]], me.clone(), json!({"name": "Lena Fischer", "email": "lena.fischer@example.com"}), None,
                       "Follow-up on launch handoff",
                       "Thanks for your time today. Here are the next steps we agreed on:\n\n1. Final assets by Friday\n2. Handoff call on Tuesday\n\nAlex",
                       now - Duration::hours(50), &format!("seed-handoff@{DOMAIN}"), None, false),
        );
    }
    let r = st.jmap(vec![json!(["Email/set", {"accountId": account, "create": Value::Object(create)}, "0"])]).await?;
    let n = r.set_ok("0")?["created"].as_object().map(|c| c.len()).unwrap_or(0);
    println!("{}: {n} messages", inbox.address);
    Ok(())
}

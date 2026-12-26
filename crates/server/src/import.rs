//! `poposta-server import-mbox`: loads an mbox file, such as Gmail's export
//! from Google Takeout, into a mailbox. Gmail labels become PoPosta labels;
//! Inbox, Sent, Starred and Unread carry over. Messages go in with JMAP
//! Email/import, so Stalwart keeps them exactly as they were; the running
//! server picks them up through its usual change feed.

use crate::access::{self, InboxRow};
use chrono::{DateTime, NaiveDateTime, Utc};
use futures::StreamExt;
use poposta_core::mbox::{self, Placement};
use poposta_stalwart::{list, s, Stalwart};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::io::BufReader;

const USAGE: &str = "usage: poposta-server import-mbox <mailbox address> <file.mbox> [--label \"Name\"] [--include-spam-and-trash] [--dry-run]";
/// Messages per Email/import call.
const BATCH: usize = 25;
/// Uploads at the same time (Stalwart allows a few per account).
const PARALLEL: usize = 4;

#[derive(Default)]
struct Options {
    address: String,
    path: String,
    label: Option<String>,
    spam_and_trash: bool,
    dry_run: bool,
}

fn options(args: &[String]) -> anyhow::Result<Options> {
    let mut o = Options::default();
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--label" => {
                let name = it.next().ok_or_else(|| anyhow::anyhow!(USAGE))?.trim().to_string();
                if name.is_empty() || name.chars().count() > mbox::MAX_LABEL {
                    anyhow::bail!("--label needs a name of up to {} characters", mbox::MAX_LABEL);
                }
                o.label = Some(name);
            }
            "--include-spam-and-trash" => o.spam_and_trash = true,
            "--dry-run" => o.dry_run = true,
            _ if !a.starts_with("--") => rest.push(a.clone()),
            _ => anyhow::bail!(USAGE),
        }
    }
    match rest.as_slice() {
        [address, path] => {
            o.address = address.trim().to_lowercase();
            o.path = path.clone();
        }
        _ => anyhow::bail!(USAGE),
    }
    Ok(o)
}

/// The mailbox's folders by role, and its labels by lowercased name.
struct Folders {
    inbox: String,
    archive: String,
    sent: String,
    junk: String,
    trash: String,
    labels: HashMap<String, String>,
    /// Labels a dry run would create.
    planned: Vec<String>,
    created: Vec<String>,
}

impl Folders {
    async fn load(st: &Stalwart, account: &str, dry_run: bool) -> anyhow::Result<Folders> {
        let r = st.jmap(vec![json!(["Mailbox/get", {"accountId": account, "properties": ["name", "role"]}, "0"])]).await?;
        let mut f = Folders {
            inbox: String::new(),
            archive: String::new(),
            sent: String::new(),
            junk: String::new(),
            trash: String::new(),
            labels: HashMap::new(),
            planned: Vec::new(),
            created: Vec::new(),
        };
        for b in list(r.get("0")?) {
            let id = s(&b["id"]);
            match b["role"].as_str() {
                Some("inbox") => f.inbox = id,
                Some("archive") => f.archive = id,
                Some("sent") => f.sent = id,
                Some("junk") => f.junk = id,
                Some("trash") => f.trash = id,
                Some(_) => {}
                None => {
                    f.labels.insert(s(&b["name"]).to_lowercase(), id);
                }
            }
        }
        // The server makes Archive on its first sync; a new mailbox may not have it yet.
        if f.archive.is_empty() && !dry_run {
            let r = st
                .jmap(vec![json!(["Mailbox/set", {"accountId": account, "create": {"a": {"name": "Archive", "role": "archive"}}}, "0"])])
                .await?;
            f.archive = s(&r.set_ok("0")?["created"]["a"]["id"]);
        }
        if f.inbox.is_empty() || f.sent.is_empty() || f.junk.is_empty() || f.trash.is_empty() {
            anyhow::bail!("this mailbox is not fully set up in the mail server yet (Inbox, Sent, Junk or Trash is missing)");
        }
        Ok(f)
    }

    /// The id of the label called `name`, made if it doesn't exist yet
    /// (`None` in a dry run).
    async fn label(&mut self, db: &PgPool, st: &Stalwart, inbox: &InboxRow, name: &str, dry_run: bool) -> anyhow::Result<Option<String>> {
        let key = name.to_lowercase();
        if let Some(id) = self.labels.get(&key) {
            return Ok(Some(id.clone()));
        }
        if dry_run {
            if !self.planned.iter().any(|p| p.to_lowercase() == key) {
                self.planned.push(name.to_string());
            }
            return Ok(None);
        }
        let account = inbox.account().map_err(|e| anyhow::anyhow!("{e:?}"))?;
        let r = st.jmap(vec![json!(["Mailbox/set", {"accountId": account, "create": {"l": {"name": name}}}, "0"])]).await?;
        let id = s(&r.set_ok("0")?["created"]["l"]["id"]);
        // Spread the four label colours, as people would pick them.
        sqlx::query("INSERT INTO label_colors (inbox_id, label_id, color) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING")
            .bind(inbox.id)
            .bind(&id)
            .bind((self.created.len() % 4) as i32)
            .execute(db)
            .await?;
        self.labels.insert(key, id.clone());
        self.created.push(name.to_string());
        Ok(Some(id))
    }
}

#[derive(Default)]
struct Stats {
    read: usize,
    imported: usize,
    already: usize,
    drafts: usize,
    chats: usize,
    spam_trash: usize,
    failed: usize,
    bytes: u64,
}

struct Job {
    /// Position in the file, counted from 1, for error messages.
    n: usize,
    raw: Vec<u8>,
    mailbox_ids: Vec<String>,
    keywords: Vec<&'static str>,
    received_at: Option<DateTime<Utc>>,
}

/// When Gmail received the message: the date on the "From " line, else the Date header.
fn received_at(msg: &mbox::Message) -> Option<DateTime<Utc>> {
    let from_line = mbox::from_line_date(&msg.from_line).map(|d| d.split_whitespace().collect::<Vec<_>>().join(" "));
    from_line
        .as_deref()
        .and_then(|d| {
            DateTime::parse_from_str(d, "%a %b %d %H:%M:%S %z %Y")
                .map(|t| t.with_timezone(&Utc))
                .or_else(|_| NaiveDateTime::parse_from_str(d, "%a %b %d %H:%M:%S %Y").map(|t| t.and_utc()))
                .ok()
        })
        .or_else(|| mbox::header(&msg.raw, "Date").and_then(|d| DateTime::parse_from_rfc2822(d.trim()).ok()).map(|t| t.with_timezone(&Utc)))
}

fn keywords(p: &Placement) -> Vec<&'static str> {
    let mut k = Vec::new();
    if !p.unread || p.sent {
        k.push("$seen");
    }
    if p.starred {
        k.push("$flagged");
    }
    k
}

pub async fn cli(db: &PgPool, st: &Stalwart, args: &[String]) -> anyhow::Result<()> {
    let o = options(args)?;
    let inbox = access::inbox(db, &o.address).await.map_err(|_| anyhow::anyhow!("no mailbox {} in PoPosta", o.address))?;
    let account = inbox
        .account()
        .map_err(|_| anyhow::anyhow!("{} is still being set up in the mail server; try again in a few minutes", inbox.address))?
        .to_string();
    let file = std::fs::File::open(&o.path).map_err(|e| anyhow::anyhow!("cannot open {}: {e}", o.path))?;
    let size = file.metadata()?.len().max(1);
    if o.dry_run {
        return run(db, st, &o, &inbox, &account, file, size).await;
    }

    // Stalwart allows the service account 50 MB of uploads an hour and
    // limits its requests: lift both for the import only, then put back
    // what was there, also when the import fails or is stopped.
    let before = st.service_permissions().await?;
    let restore = if is_unlimited(&before) { json!({"@type": "Inherit"}) } else { before };
    st.set_service_permissions(Stalwart::unlimited_permissions()).await?;
    let result = tokio::select! {
        r = run(db, st, &o, &inbox, &account, file, size) => r,
        _ = tokio::signal::ctrl_c() => Err(anyhow::anyhow!("stopped; running the same command again continues where it left off")),
    };
    if let Err(e) = st.set_service_permissions(restore.clone()).await {
        eprintln!("Could not put back the mail server's limits for PoPosta's service account ({e}). In Stalwart, set its permissions back to {restore}");
    }
    result
}

/// True for the permissions an import sets: what an import that was cut off
/// leaves behind. The account's role grants what it needs without them.
fn is_unlimited(p: &Value) -> bool {
    let keys = |k: &str| p[k].as_object().map(|m| m.iter().filter(|(_, v)| v.as_bool() == Some(true)).map(|(k, _)| k.as_str()).collect::<HashSet<_>>()).unwrap_or_default();
    p["@type"] == "Merge" && keys("enabledPermissions") == HashSet::from(["unlimitedUploads", "unlimitedRequests"]) && keys("disabledPermissions").is_empty()
}

async fn run(db: &PgPool, st: &Stalwart, o: &Options, inbox: &InboxRow, account: &str, file: std::fs::File, size: u64) -> anyhow::Result<()> {
    let mut folders = Folders::load(st, account, o.dry_run).await?;

    // Running it again skips what is already there (same Message-ID).
    let mut known: HashSet<String> =
        sqlx::query_scalar("SELECT message_id FROM mail_index WHERE inbox_id = $1 AND message_id IS NOT NULL")
            .bind(inbox.id)
            .fetch_all(db)
            .await?
            .into_iter()
            .collect();
    // Without a Message-ID, the time and subject have to do.
    let mut known_untagged: HashSet<(i64, String)> =
        sqlx::query_as::<_, (DateTime<Utc>, String)>("SELECT received_at, subject FROM mail_index WHERE inbox_id = $1 AND message_id IS NULL")
            .bind(inbox.id)
            .fetch_all(db)
            .await?
            .into_iter()
            .map(|(at, subject)| (at.timestamp(), subject.trim().to_string()))
            .collect();

    println!(
        "{} {} into {}{}",
        if o.dry_run { "Checking" } else { "Importing" },
        o.path,
        inbox.address,
        if o.dry_run { " (dry run: nothing is changed)" } else { "" }
    );
    let mut stats = Stats::default();
    let mut batch: Vec<Job> = Vec::new();
    let mut next_report = 500;
    for msg in mbox::Reader::new(BufReader::with_capacity(1 << 20, file)) {
        let msg = msg?;
        stats.read += 1;
        stats.bytes += msg.raw.len() as u64 + msg.from_line.len() as u64 + 2;
        let n = stats.read;
        let p = mbox::placement(&mbox::header(&msg.raw, "X-Gmail-Labels").map(|v| mbox::gmail_labels(&v)).unwrap_or_default());
        if p.chat {
            stats.chats += 1;
            continue;
        }
        if p.draft {
            stats.drafts += 1;
            continue;
        }
        if (p.spam || p.trash) && !o.spam_and_trash {
            stats.spam_trash += 1;
            continue;
        }
        let received = received_at(&msg);
        let new = match mbox::message_id(&msg.raw) {
            Some(id) => known.insert(id),
            None => match received {
                Some(at) => {
                    let subject = mbox::decode_words(&mbox::header(&msg.raw, "Subject").unwrap_or_default());
                    known_untagged.insert((at.timestamp(), subject.trim().to_string()))
                }
                None => true,
            },
        };
        if !new {
            stats.already += 1;
            continue;
        }
        let mut mailbox_ids = Vec::new();
        if p.trash {
            mailbox_ids.push(folders.trash.clone());
        } else if p.spam {
            mailbox_ids.push(folders.junk.clone());
        } else {
            if p.inbox {
                mailbox_ids.push(folders.inbox.clone());
            }
            if p.sent {
                mailbox_ids.push(folders.sent.clone());
            }
            if mailbox_ids.is_empty() {
                mailbox_ids.push(folders.archive.clone());
            }
            for name in p.labels.iter().chain(o.label.iter()) {
                if let Some(id) = folders.label(db, st, inbox, name, o.dry_run).await? {
                    if !mailbox_ids.contains(&id) {
                        mailbox_ids.push(id);
                    }
                }
            }
        }
        let job = Job { n, mailbox_ids, keywords: keywords(&p), received_at: received, raw: msg.raw };
        if o.dry_run {
            stats.imported += 1;
        } else {
            batch.push(job);
            if batch.len() >= BATCH {
                flush(st, account, &mut batch, &mut stats).await?;
            }
        }
        if stats.read >= next_report {
            next_report += 500;
            println!(
                "  {} read ({}%), {} {}",
                stats.read,
                (stats.bytes * 100 / size).min(100),
                stats.imported,
                if o.dry_run { "to import" } else { "imported" }
            );
        }
    }
    flush(st, account, &mut batch, &mut stats).await?;

    let verb = if o.dry_run { "would be imported" } else { "imported" };
    println!("{} messages read: {} {verb}", stats.read, stats.imported);
    for (count, what) in [
        (stats.already, "already in the mailbox (same Message-ID, or same time and subject)"),
        (stats.drafts, "drafts, skipped"),
        (stats.chats, "chats, skipped"),
        (stats.spam_trash, "in Spam or Trash, skipped (--include-spam-and-trash brings them)"),
        (stats.failed, "failed (see above)"),
    ] {
        if count > 0 {
            println!("  {count} {what}");
        }
    }
    if o.dry_run {
        if !folders.planned.is_empty() {
            println!("Labels to create ({}): {}", folders.planned.len(), folders.planned.join(", "));
        }
        return Ok(());
    }
    if !folders.created.is_empty() {
        println!("Labels created ({}): {}", folders.created.len(), folders.created.join(", "));
    }
    let file_name = std::path::Path::new(&o.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let detail = format!("{} messages from {file_name}", stats.imported);
    crate::admin::audit(db, None, Some(inbox.id), "mail.imported", None, Some(&detail), "cli").await.map_err(|e| anyhow::anyhow!("{e:?}"))?;
    if stats.failed > 0 {
        anyhow::bail!("{} messages could not be imported; running the same command again retries only those", stats.failed);
    }
    Ok(())
}

/// Uploads the batch and imports it in one Email/import call.
async fn flush(st: &Stalwart, account: &str, batch: &mut Vec<Job>, stats: &mut Stats) -> anyhow::Result<()> {
    if batch.is_empty() {
        return Ok(());
    }
    let jobs = std::mem::take(batch);
    let uploaded: Vec<(Job, Result<String, String>)> = futures::stream::iter(jobs.into_iter().map(|mut job| async move {
        let raw = std::mem::take(&mut job.raw);
        let r = st.upload(account, "message/rfc822", raw).await.map(|(blob, _)| blob).map_err(|e| e.to_string());
        (job, r)
    }))
    .buffered(PARALLEL)
    .collect()
    .await;

    let mut emails = Map::new();
    let mut by_key = HashMap::new();
    for (job, r) in uploaded {
        match r {
            Ok(blob) => {
                let key = format!("m{}", job.n);
                let mut e = json!({
                    "blobId": blob,
                    "mailboxIds": job.mailbox_ids.iter().map(|id| (id.clone(), Value::Bool(true))).collect::<Map<_, _>>(),
                    "keywords": job.keywords.iter().map(|k| (k.to_string(), Value::Bool(true))).collect::<Map<_, _>>(),
                });
                if let Some(at) = job.received_at {
                    e["receivedAt"] = json!(at.format("%Y-%m-%dT%H:%M:%SZ").to_string());
                }
                emails.insert(key.clone(), e);
                by_key.insert(key, job.n);
            }
            Err(e) => {
                stats.failed += 1;
                eprintln!("message {}: upload failed: {e}", job.n);
            }
        }
    }
    if emails.is_empty() {
        return Ok(());
    }
    let r = st.jmap(vec![json!(["Email/import", {"accountId": account, "emails": emails}, "0"])]).await?;
    let body = r.get("0")?;
    stats.imported += body["created"].as_object().map(|m| m.len()).unwrap_or(0);
    if let Some(failed) = body["notCreated"].as_object() {
        for (key, err) in failed {
            stats.failed += 1;
            let n = by_key.get(key).copied().unwrap_or(0);
            let why = err["description"].as_str().or(err["type"].as_str()).unwrap_or("refused");
            eprintln!("message {n}: not imported: {why}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(from_line: &str, raw: &str) -> mbox::Message {
        mbox::Message { from_line: from_line.into(), raw: raw.as_bytes().to_vec() }
    }

    #[test]
    fn dates_from_the_from_line_or_the_header() {
        let t = received_at(&msg("From 1@xxx Sun Mar  3 08:04:17 +0100 2019", "Subject: x\n\n"));
        assert_eq!(t.unwrap().to_rfc3339(), "2019-03-03T07:04:17+00:00");
        let t = received_at(&msg("From MAILER-DAEMON Wed Mar 13 08:04:17 2019", ""));
        assert_eq!(t.unwrap().to_rfc3339(), "2019-03-13T08:04:17+00:00");
        let t = received_at(&msg("From x", "Date: Tue, 1 Jul 2003 10:52:37 +0200\n\n"));
        assert_eq!(t.unwrap().to_rfc3339(), "2003-07-01T08:52:37+00:00");
        assert!(received_at(&msg("From x", "Subject: x\n\n")).is_none());
    }

    #[test]
    fn leftover_permissions() {
        assert!(is_unlimited(&Stalwart::unlimited_permissions()));
        assert!(!is_unlimited(&json!({"@type": "Inherit"})));
        assert!(!is_unlimited(&json!({"@type": "Merge", "enabledPermissions": {"unlimitedUploads": true, "unlimitedRequests": true, "impersonate": true}})));
    }

    #[test]
    fn read_state() {
        let p = |unread, sent| Placement { unread, sent, ..Default::default() };
        assert_eq!(keywords(&p(false, false)), vec!["$seen"]);
        assert!(keywords(&p(true, false)).is_empty());
        assert_eq!(keywords(&p(true, true)), vec!["$seen"]);
    }

    #[test]
    fn arguments() {
        let a = |v: &[&str]| options(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let o = a(&["Info@Example.com", "mail.mbox", "--label", "From Gmail", "--dry-run"]).unwrap();
        assert_eq!((o.address.as_str(), o.path.as_str(), o.label.as_deref(), o.dry_run), ("info@example.com", "mail.mbox", Some("From Gmail"), true));
        assert!(a(&["info@example.com"]).is_err());
        assert!(a(&["info@example.com", "x.mbox", "--bogus"]).is_err());
    }
}

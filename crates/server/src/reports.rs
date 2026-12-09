//! DMARC aggregate (RFC 7489) and TLS-RPT (RFC 8460) reports.
//!
//! Report mails are recognised when indexed (kind "report", see
//! `classify::is_mail_report`) and left out of the statistics. Every few
//! minutes PoPosta reads the new ones: it unpacks the attachment (zip, gzip
//! or plain), parses the XML or JSON, stores the result, and then archives
//! the mail or moves it to Trash, as set for the report's domain (Trash by
//! default). A mail that can't be read keeps its error and stays put.
//!
//! The results are shown under Server health → Reports.

use crate::access;
use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError};
use crate::AppState;
use axum::extract::{Path, State};
use axum::Json;
use chrono::{DateTime, Duration, TimeZone, Utc};
use poposta_api_types::{
    ActionResult, BotScope, DmarcRow, DmarcSource, DmarcSummary, MailReport, MailReports, ReportSettingsUpdate, Role, TlsFailure, TlsSummary,
};
use poposta_stalwart::list;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::Read;
use std::net::IpAddr;
use uuid::Uuid;

/// Largest attachment read, and largest unpacked report: real reports are
/// kilobytes, rarely a few MB. A bigger one is refused, not cut, so a small
/// "zip bomb" can't use up the memory.
const MAX_ATTACHMENT: usize = 20 << 20;
const MAX_REPORT: u64 = 10 << 20;
/// Rows kept per report.
const MAX_ROWS: usize = 5_000;
/// Days the summaries cover.
const DAYS: i64 = 30;

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

/// One report, ready to store.
#[derive(Debug, PartialEq)]
pub struct Parsed {
    pub kind: &'static str,
    pub domain: String,
    pub org: String,
    pub report_id: String,
    pub begins: DateTime<Utc>,
    pub ends: DateTime<Utc>,
    pub total: i64,
    pub failed: i64,
    pub details: Value,
}

/// Unpacks a zip (its first file), gzip, or plain attachment.
fn unpack(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    if bytes.starts_with(b"PK\x03\x04") {
        // Local file header (APPNOTE 4.3.7): the first file is the report.
        let u16_at = |i: usize| bytes.get(i..i + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize);
        let (Some(method), Some(name_len), Some(extra_len)) = (u16_at(8), u16_at(26), u16_at(28)) else {
            return Err("zip file too short".into());
        };
        let data = bytes.get(30 + name_len + extra_len..).ok_or("zip file too short")?;
        match method {
            8 => {
                flate2::read::DeflateDecoder::new(data).take(MAX_REPORT + 1).read_to_end(&mut out).map_err(|e| format!("zip: {e}"))?;
            }
            0 => {
                let size = bytes.get(18..22).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize).unwrap_or(0);
                out.extend_from_slice(data.get(..size).filter(|_| size > 0).ok_or("zip: stored file without a size")?);
            }
            m => return Err(format!("zip: compression method {m} not supported")),
        }
    } else if bytes.starts_with(&[0x1f, 0x8b]) {
        flate2::read::MultiGzDecoder::new(bytes).take(MAX_REPORT + 1).read_to_end(&mut out).map_err(|e| format!("gzip: {e}"))?;
    } else {
        out.extend_from_slice(bytes);
    }
    if out.len() as u64 > MAX_REPORT {
        return Err(format!("report larger than {} MB unpacked", MAX_REPORT >> 20));
    }
    Ok(out)
}

/// A DMARC (XML) or TLS-RPT (JSON) report from an attachment.
pub fn parse(bytes: &[u8]) -> Result<Parsed, String> {
    let raw = unpack(bytes)?;
    let text = String::from_utf8_lossy(&raw);
    let text = text.trim_start_matches('\u{feff}').trim();
    if text.starts_with('{') {
        parse_tlsrpt(text)
    } else if text.starts_with('<') {
        parse_dmarc(text)
    } else {
        Err("neither a DMARC (XML) nor a TLS (JSON) report".into())
    }
}

fn parse_dmarc(xml: &str) -> Result<Parsed, String> {
    let opt = roxmltree::ParsingOptions { allow_dtd: false, nodes_limit: 500_000 };
    let doc = roxmltree::Document::parse_with_options(xml, opt).map_err(|e| format!("XML: {e}"))?;
    let root = doc.root_element();
    if root.tag_name().name() != "feedback" {
        return Err(format!("XML <{}> is not a DMARC report", root.tag_name().name()));
    }
    fn at<'a>(n: roxmltree::Node<'a, 'a>, path: &[&str]) -> Option<roxmltree::Node<'a, 'a>> {
        path.iter().try_fold(n, |n, p| n.children().find(|c| c.tag_name().name() == *p))
    }
    let text = |n: roxmltree::Node, path: &[&str]| at(n, path).and_then(|c| c.text()).map(|t| t.trim().to_string()).unwrap_or_default();
    let secs = |n: roxmltree::Node, path: &[&str]| -> Result<DateTime<Utc>, String> {
        let s = text(n, path);
        s.parse::<i64>().ok().and_then(|v| Utc.timestamp_opt(v, 0).single()).ok_or_else(|| format!("bad date {s:?} in {}", path.join("/")))
    };
    let domain = text(root, &["policy_published", "domain"]).to_lowercase();
    if domain.is_empty() {
        return Err("DMARC report without a domain".into());
    }
    let mut rows = Vec::new();
    let (mut total, mut failed) = (0i64, 0i64);
    for rec in root.children().filter(|c| c.tag_name().name() == "record") {
        let count: i64 = text(rec, &["row", "count"]).parse().unwrap_or(0);
        let dkim = text(rec, &["row", "policy_evaluated", "dkim"]).to_lowercase();
        let spf = text(rec, &["row", "policy_evaluated", "spf"]).to_lowercase();
        total += count;
        if dkim != "pass" && spf != "pass" {
            failed += count;
        }
        if rows.len() >= MAX_ROWS {
            continue;
        }
        rows.push(json!({
            "ip": text(rec, &["row", "source_ip"]),
            "count": count,
            "header_from": text(rec, &["identifiers", "header_from"]).to_lowercase(),
            "disposition": text(rec, &["row", "policy_evaluated", "disposition"]).to_lowercase(),
            "dkim": dkim,
            "spf": spf,
        }));
    }
    Ok(Parsed {
        kind: "dmarc",
        domain,
        org: text(root, &["report_metadata", "org_name"]),
        report_id: text(root, &["report_metadata", "report_id"]),
        begins: secs(root, &["report_metadata", "date_range", "begin"])?,
        ends: secs(root, &["report_metadata", "date_range", "end"])?,
        total,
        failed,
        details: json!({"policy": text(root, &["policy_published", "p"]), "rows": rows}),
    })
}

fn parse_tlsrpt(text: &str) -> Result<Parsed, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("JSON: {e}"))?;
    let date = |k: &str| -> Result<DateTime<Utc>, String> {
        let s = v["date-range"][k].as_str().unwrap_or("");
        DateTime::parse_from_rfc3339(s).map(|d| d.with_timezone(&Utc)).map_err(|_| format!("bad date {s:?} in date-range/{k}"))
    };
    let policies = v["policies"].as_array().cloned().unwrap_or_default();
    let domain = policies.iter().find_map(|p| p["policy"]["policy-domain"].as_str()).unwrap_or("").to_lowercase();
    if domain.is_empty() {
        return Err("TLS report without a policy domain".into());
    }
    let (mut ok, mut failed) = (0i64, 0i64);
    let mut failures = Vec::new();
    let mut summary = Vec::new();
    for p in &policies {
        let s = p["summary"]["total-successful-session-count"].as_i64().unwrap_or(0);
        let f = p["summary"]["total-failure-session-count"].as_i64().unwrap_or(0);
        ok += s;
        failed += f;
        summary.push(json!({"type": p["policy"]["policy-type"], "domain": p["policy"]["policy-domain"], "successful": s, "failed": f}));
        for d in p["failure-details"].as_array().into_iter().flatten().take(MAX_ROWS) {
            failures.push(json!({
                "result": d["result-type"].as_str().unwrap_or(""),
                "mx": d["receiving-mx-hostname"].as_str().unwrap_or(""),
                "sending_ip": d["sending-mta-ip"].as_str().unwrap_or(""),
                "sessions": d["failed-session-count"].as_i64().unwrap_or(0),
            }));
        }
    }
    Ok(Parsed {
        kind: "tlsrpt",
        domain,
        org: v["organization-name"].as_str().unwrap_or("").to_string(),
        report_id: v["report-id"].as_str().unwrap_or("").to_string(),
        begins: date("start-datetime")?,
        ends: date("end-datetime")?,
        total: ok + failed,
        failed,
        details: json!({"policies": summary, "failures": failures}),
    })
}

// ---------------------------------------------------------------------------
// Reading the report mails
// ---------------------------------------------------------------------------

/// Reads new report mails every 5 minutes (first a minute after start).
pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        loop {
            if let Err(e) = sweep(&state).await {
                tracing::warn!(error = ?e, "reports: could not read the report mails");
            }
            tokio::time::sleep(std::time::Duration::from_secs(5 * 60)).await;
        }
    });
}

async fn sweep(state: &AppState) -> ApiResult<()> {
    let todo: Vec<(Uuid, String, Option<String>)> = sqlx::query_as(
        "SELECT m.inbox_id, m.email_id, i.stalwart_account_id FROM mail_index m JOIN inboxes i ON i.id = m.inbox_id
          WHERE m.kind = 'report' AND NOT m.is_sent AND NOT m.is_draft
            AND NOT EXISTS (SELECT 1 FROM report_mails r WHERE r.inbox_id = m.inbox_id AND r.email_id = m.email_id)
          ORDER BY m.received_at LIMIT 100",
    )
    .fetch_all(&state.db)
    .await?;
    for (inbox, email_id, account) in todo {
        let Some(account) = account else { continue };
        // Marked before reading: if reading it crashes the server, it is not
        // tried again on every start.
        sqlx::query("INSERT INTO report_mails (inbox_id, email_id, error) VALUES ($1, $2, 'stopped while reading it') ON CONFLICT DO NOTHING")
            .bind(inbox)
            .bind(&email_id)
            .execute(&state.db)
            .await?;
        let result = read_mail(state, inbox, &account, &email_id).await;
        let error = match &result {
            Ok(Some(p)) => {
                tracing::info!(kind = p.kind, domain = %p.domain, org = %p.org, total = p.total, failed = p.failed, "reports: read a report");
                None
            }
            Ok(None) => Some("no report in the attachments".to_string()),
            Err(e) => Some(e.clone()),
        };
        if let Some(e) = &error {
            tracing::warn!(%inbox, email = %email_id, error = %e, "reports: could not read a report mail");
        }
        sqlx::query(
            "INSERT INTO report_mails (inbox_id, email_id, error) VALUES ($1, $2, $3)
             ON CONFLICT (inbox_id, email_id) DO UPDATE SET error = EXCLUDED.error, processed_at = now()",
        )
        .bind(inbox)
        .bind(&email_id)
        .bind(error)
        .execute(&state.db)
        .await?;
    }
    Ok(())
}

/// Reads one report mail; stores the report and archives or deletes the
/// mail. Ok(None): no report among its attachments.
async fn read_mail(state: &AppState, inbox: Uuid, account: &str, email_id: &str) -> Result<Option<Parsed>, String> {
    let r = state
        .st
        .jmap(vec![json!(["Email/get", {
            "accountId": account, "ids": [email_id],
            "properties": ["attachments", "mailboxIds", "subject"],
            "bodyProperties": ["blobId", "type", "name", "size"],
        }, "0"])])
        .await
        .map_err(|e| e.to_string())?;
    let Some(email) = list(r.get("0").map_err(|e| e.to_string())?).into_iter().next() else {
        return Err("the mail is no longer there".into());
    };
    let mut last_error = None;
    let mut parsed = None;
    for a in email["attachments"].as_array().into_iter().flatten() {
        let (blob, mime, name) = (a["blobId"].as_str().unwrap_or(""), a["type"].as_str().unwrap_or(""), a["name"].as_str().unwrap_or("report"));
        let looks = ["zip", "gzip", "xml", "json", "tlsrpt", "octet-stream"].iter().any(|t| mime.contains(t))
            || [".zip", ".gz", ".xml", ".json"].iter().any(|e| name.to_lowercase().ends_with(e));
        if blob.is_empty() || !looks || a["size"].as_u64().unwrap_or(0) as usize > MAX_ATTACHMENT {
            continue;
        }
        let bytes = match state.st.download(account, blob, name, mime).await {
            Ok(res) => res.bytes().await.map_err(|e| e.to_string())?,
            Err(e) => {
                last_error = Some(e.to_string());
                continue;
            }
        };
        match parse(&bytes) {
            Ok(p) => {
                parsed = Some(p);
                break;
            }
            Err(e) => last_error = Some(format!("{name}: {e}")),
        }
    }
    let Some(p) = parsed else {
        return match last_error {
            Some(e) => Err(e),
            None => Ok(None),
        };
    };
    // Reports about someone else's domain are not ours to show: anyone can
    // mail a made-up report.
    let ours: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM inboxes WHERE lower(domain) = lower($1) OR lower($1) LIKE '%.' || lower(domain))")
        .bind(&p.domain)
        .fetch_one(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    if !ours {
        return Err(format!("the report is about {}, not one of this server's domains", p.domain));
    }
    sqlx::query(
        "INSERT INTO mail_reports (kind, domain, org, report_id, begins, ends, total, failed, details, inbox_id, email_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) ON CONFLICT (kind, org, report_id) DO NOTHING",
    )
    .bind(p.kind)
    .bind(&p.domain)
    .bind(&p.org)
    .bind(&p.report_id)
    .bind(p.begins)
    .bind(p.ends)
    .bind(p.total)
    .bind(p.failed)
    .bind(&p.details)
    .bind(inbox)
    .bind(email_id)
    .execute(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    put_away(state, inbox, account, email_id, &email["mailboxIds"], &p.domain).await?;
    Ok(Some(p))
}

/// Archives the read report mail, or moves it to Trash, as set for its
/// domain. Only from the Inbox: a mail someone already moved stays there.
async fn put_away(state: &AppState, inbox: Uuid, account: &str, email_id: &str, mailbox_ids: &Value, domain: &str) -> Result<(), String> {
    let boxes = access::boxes(&state.db, inbox).await.map_err(|e| format!("{e:?}"))?;
    if mailbox_ids.get(&boxes.inbox).is_none() {
        return Ok(());
    }
    let to = if after_read(&state.db, domain).await == "delete" { &boxes.trash } else { &boxes.archive };
    if to.is_empty() {
        return Ok(());
    }
    let mut patch = Map::new();
    patch.insert(format!("mailboxIds/{}", boxes.inbox), Value::Null);
    patch.insert(format!("mailboxIds/{to}"), Value::Bool(true));
    let mut update = Map::new();
    update.insert(email_id.to_string(), Value::Object(patch));
    let r = state
        .st
        .jmap(vec![json!(["Email/set", {"accountId": account, "update": update}, "0"])])
        .await
        .map_err(|e| e.to_string())?;
    r.set_ok("0").map_err(|e| e.to_string())?;
    Ok(())
}

async fn after_read(db: &sqlx::PgPool, domain: &str) -> String {
    sqlx::query_scalar::<_, String>("SELECT after_read FROM report_settings WHERE domain = $1")
        .bind(domain.to_lowercase())
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| "delete".into())
}

// ---------------------------------------------------------------------------
// API
// ---------------------------------------------------------------------------

/// Addresses of the domain's mail servers (its MX hosts), to mark our own
/// sending address among the DMARC sources.
async fn own_ips(domain: &str) -> HashSet<IpAddr> {
    let mut out = HashSet::new();
    let Some(r) = crate::health::resolver() else { return out };
    for m in crate::dns::mx(r, domain).await.unwrap_or_default() {
        out.extend(crate::dns::ips(r, &m).await);
    }
    out
}

type ReportRow = (i64, String, String, String, DateTime<Utc>, DateTime<Utc>, i64, i64, Value);

/// GET /api/v1/inboxes/{inbox}/reports — DMARC and TLS reports about the
/// mailbox's domain, for everyone who sees its Server health.
pub async fn get(State(s): State<AppState>, user: CurrentUser, Path(inbox): Path<String>) -> ApiResult<Json<MailReports>> {
    let inbox = if user.may(BotScope::Health) {
        access::inbox(&s.db, &inbox).await?
    } else {
        access::require(&s.db, &user, &inbox, Role::Viewer).await?.0
    };
    let domain = inbox.domain.to_lowercase();
    let rows: Vec<ReportRow> = sqlx::query_as(
        "SELECT id, kind, org, report_id, begins, ends, total, failed, details FROM mail_reports
          WHERE domain = $1 ORDER BY ends DESC, id DESC LIMIT 200",
    )
    .bind(&domain)
    .fetch_all(&s.db)
    .await?;
    let since = Utc::now() - Duration::days(DAYS);
    let ours = own_ips(&domain).await;
    let mut dmarc = DmarcSummary::default();
    let mut tls = TlsSummary::default();
    let (mut dmarc_orgs, mut tls_orgs) = (BTreeSet::new(), BTreeSet::new());
    let mut sources: BTreeMap<String, (i64, i64)> = BTreeMap::new();
    let mut tls_fail: BTreeMap<(String, String, String), i64> = BTreeMap::new();
    let mut reports = Vec::new();
    for (id, kind, org, report_id, begins, ends, total, failed, details) in rows {
        let dmarc_rows: Vec<DmarcRow> = details["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| DmarcRow {
                ip: r["ip"].as_str().unwrap_or("").into(),
                count: r["count"].as_i64().unwrap_or(0),
                header_from: r["header_from"].as_str().unwrap_or("").into(),
                disposition: r["disposition"].as_str().unwrap_or("").into(),
                dkim: r["dkim"].as_str().unwrap_or("").into(),
                spf: r["spf"].as_str().unwrap_or("").into(),
            })
            .collect();
        let tls_failures: Vec<TlsFailure> = details["failures"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|f| TlsFailure {
                result: f["result"].as_str().unwrap_or("").into(),
                mx: f["mx"].as_str().unwrap_or("").into(),
                sending_ip: f["sending_ip"].as_str().unwrap_or("").into(),
                sessions: f["sessions"].as_i64().unwrap_or(0),
            })
            .collect();
        if ends >= since {
            if kind == "dmarc" {
                dmarc.reports += 1;
                dmarc.messages += total;
                dmarc.passed += total - failed;
                dmarc_orgs.insert(org.clone());
                for r in &dmarc_rows {
                    let e = sources.entry(r.ip.clone()).or_default();
                    e.0 += r.count;
                    if r.dkim == "pass" || r.spf == "pass" {
                        e.1 += r.count;
                    }
                }
            } else {
                tls.reports += 1;
                tls.successful += total - failed;
                tls.failed += failed;
                tls_orgs.insert(org.clone());
                for f in &tls_failures {
                    *tls_fail.entry((f.result.clone(), f.mx.clone(), f.sending_ip.clone())).or_default() += f.sessions;
                }
            }
        }
        if reports.len() < 100 {
            reports.push(MailReport {
                id,
                kind,
                org,
                report_id,
                begins: begins.timestamp_millis(),
                ends: ends.timestamp_millis(),
                total,
                failed,
                policy: details["policy"].as_str().unwrap_or("").into(),
                dmarc_rows,
                tls_failures,
            });
        }
    }
    dmarc.reporters = dmarc_orgs.into_iter().collect();
    tls.reporters = tls_orgs.into_iter().collect();
    let mut src: Vec<DmarcSource> = sources
        .into_iter()
        .map(|(ip, (messages, passed))| DmarcSource { ours: ip.parse().is_ok_and(|a: IpAddr| ours.contains(&a)), ip, messages, passed })
        .collect();
    src.sort_by(|a, b| b.messages.cmp(&a.messages));
    dmarc.sources = src;
    let mut fails: Vec<TlsFailure> =
        tls_fail.into_iter().map(|((result, mx, sending_ip), sessions)| TlsFailure { result, mx, sending_ip, sessions }).collect();
    fails.sort_by(|a, b| b.sessions.cmp(&a.sessions));
    tls.failures = fails;
    let unreadable: Vec<(String, String)> = sqlx::query_as(
        "SELECT COALESCE(m.subject, r.email_id), r.error FROM report_mails r LEFT JOIN mail_index m ON m.inbox_id = r.inbox_id AND m.email_id = r.email_id
          WHERE r.inbox_id = $1 AND r.error IS NOT NULL ORDER BY r.processed_at DESC LIMIT 20",
    )
    .bind(inbox.id)
    .fetch_all(&s.db)
    .await?;
    Ok(Json(MailReports {
        after_read: after_read(&s.db, &domain).await,
        can_edit: user.may(BotScope::Health),
        days: DAYS,
        dmarc,
        tls,
        reports,
        unreadable: unreadable.into_iter().map(|(subject, error)| format!("{subject}: {error}")).collect(),
        domain,
    }))
}

/// PUT /api/v1/inboxes/{inbox}/reports/settings — archive or delete report
/// mails of the mailbox's domain once read. PoPosta admins only.
pub async fn set(
    State(s): State<AppState>,
    user: CurrentUser,
    Path(inbox): Path<String>,
    Json(req): Json<ReportSettingsUpdate>,
) -> ApiResult<Json<ActionResult>> {
    if !user.may(BotScope::Health) {
        return Err(AppError::Forbidden("PoPosta admins only".into()));
    }
    let inbox = access::inbox(&s.db, &inbox).await?;
    let after = match req.after_read.as_str() {
        a @ ("archive" | "delete") => a,
        _ => return Err(AppError::BadRequest("after_read must be archive or delete".into())),
    };
    let domain = inbox.domain.to_lowercase();
    sqlx::query(
        "INSERT INTO report_settings (domain, after_read, updated_by) VALUES ($1, $2, $3)
         ON CONFLICT (domain) DO UPDATE SET after_read = EXCLUDED.after_read, updated_by = EXCLUDED.updated_by, updated_at = now()",
    )
    .bind(&domain)
    .bind(after)
    .bind(user.id)
    .execute(&s.db)
    .await?;
    let message = if after == "delete" {
        format!("Report mails for {domain} go to Trash once read")
    } else {
        format!("Report mails for {domain} are archived once read")
    };
    Ok(Json(ActionResult { message, undo_token: None }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const DMARC: &str = r#"<?xml version="1.0" encoding="UTF-8" ?>
<feedback>
  <report_metadata><org_name>google.com</org_name><email>noreply-dmarc-support@google.com</email>
    <report_id>4683603571</report_id><date_range><begin>1764892800</begin><end>1764979199</end></date_range></report_metadata>
  <policy_published><domain>poposta.com</domain><adkim>s</adkim><aspf>s</aspf><p>reject</p><sp>reject</sp><pct>100</pct></policy_published>
  <record><row><source_ip>87.229.101.103</source_ip><count>3</count>
    <policy_evaluated><disposition>none</disposition><dkim>pass</dkim><spf>pass</spf></policy_evaluated></row>
    <identifiers><header_from>poposta.com</header_from></identifiers>
    <auth_results><dkim><domain>poposta.com</domain><result>pass</result></dkim><spf><domain>poposta.com</domain><result>pass</result></spf></auth_results></record>
  <record><row><source_ip>203.0.113.9</source_ip><count>2</count>
    <policy_evaluated><disposition>reject</disposition><dkim>fail</dkim><spf>fail</spf></policy_evaluated></row>
    <identifiers><header_from>poposta.com</header_from></identifiers></record>
</feedback>"#;

    const TLS: &str = r#"{"organization-name":"Google Inc.","date-range":{"start-datetime":"2026-12-05T00:00:00Z","end-datetime":"2026-12-05T23:59:59Z"},
"contact-info":"smtp-tls-reporting@google.com","report-id":"2026-12-05T00:00:00Z_poposta.com",
"policies":[{"policy":{"policy-type":"sts","policy-string":["version: STSv1","mode: testing"],"policy-domain":"poposta.com","mx-host":["mail.poposta.com"]},
"summary":{"total-successful-session-count":5,"total-failure-session-count":1},
"failure-details":[{"result-type":"certificate-host-mismatch","sending-mta-ip":"209.85.220.41","receiving-mx-hostname":"mail.poposta.com","failed-session-count":1}]}]}"#;

    fn zip_one(name: &str, data: &[u8]) -> Vec<u8> {
        let mut deflated = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        deflated.write_all(data).unwrap();
        let body = deflated.finish().unwrap();
        // Sizes left at 0 with bit 3 set, as streaming zip writers do.
        let mut z = b"PK\x03\x04".to_vec();
        z.extend_from_slice(&[20, 0, 8, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        z.extend_from_slice(&(name.len() as u16).to_le_bytes());
        z.extend_from_slice(&[0, 0]);
        z.extend_from_slice(name.as_bytes());
        z.extend_from_slice(&body);
        z
    }

    #[test]
    fn dmarc_from_zip() {
        let p = parse(&zip_one("google.com!poposta.com!1764892800!1764979199.xml", DMARC.as_bytes())).unwrap();
        assert_eq!((p.kind, p.domain.as_str(), p.org.as_str(), p.report_id.as_str()), ("dmarc", "poposta.com", "google.com", "4683603571"));
        assert_eq!((p.total, p.failed), (5, 2));
        assert_eq!(p.details["policy"], "reject");
        assert_eq!(p.details["rows"][1]["disposition"], "reject");
        assert_eq!(p.begins.timestamp(), 1764892800);
    }

    #[test]
    fn tlsrpt_from_gzip() {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(TLS.as_bytes()).unwrap();
        let p = parse(&gz.finish().unwrap()).unwrap();
        assert_eq!((p.kind, p.domain.as_str(), p.org.as_str()), ("tlsrpt", "poposta.com", "Google Inc."));
        assert_eq!((p.total, p.failed), (6, 1));
        assert_eq!(p.details["failures"][0]["result"], "certificate-host-mismatch");
    }

    #[test]
    fn plain_and_garbage() {
        assert!(parse(DMARC.as_bytes()).is_ok());
        assert!(parse(b"hello").is_err());
        assert!(parse(b"<html><body>no</body></html>").is_err());
    }
}

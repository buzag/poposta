//! Rules-only classification of received mail for the statistics and the
//! "Waiting for reply" view: was it written by a person (it may need an
//! answer), sent by a machine, or a delivery failure? And is a short reply a
//! plain "thank you" that closes the conversation?

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Human,
    Auto,
    Bounce,
    /// A DMARC aggregate or TLS-RPT report: processed, not counted as mail.
    Report,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Human => "human",
            Kind::Auto => "auto",
            Kind::Bounce => "bounce",
            Kind::Report => "report",
        }
    }
    pub fn parse(s: &str) -> Option<Kind> {
        match s {
            "human" => Some(Kind::Human),
            "auto" => Some(Kind::Auto),
            "bounce" => Some(Kind::Bounce),
            "report" => Some(Kind::Report),
            _ => None,
        }
    }
}

/// The header fields the rules look at (absent headers are None).
#[derive(Clone, Debug, Default)]
pub struct Signals<'a> {
    pub from_email: &'a str,
    pub subject: &'a str,
    pub auto_submitted: Option<&'a str>,
    pub precedence: Option<&'a str>,
    pub list_id: Option<&'a str>,
    pub list_unsubscribe: Option<&'a str>,
    pub feedback_id: Option<&'a str>,
    pub auto_response_suppress: Option<&'a str>,
    pub return_path: Option<&'a str>,
    pub content_type: Option<&'a str>,
    /// Bulk-mail services mark their mail (X-SES-Outgoing, X-Mailgun-Sid, …).
    pub bulk_sender_header: bool,
    /// Someone in the team has written to this sender before.
    pub we_wrote_to_them: bool,
}

/// Local parts that machines send from.
const MACHINE_LOCALS: &[&str] = &[
    "noreply", "no-reply", "no_reply", "donotreply", "do-not-reply", "do_not_reply", "notifications", "notification",
    "notify", "notifier", "alerts", "alert", "mailer-daemon", "postmaster", "bounce", "bounces", "newsletter",
    "newsletters", "news", "digest", "updates", "automated", "auto", "robot", "system", "daemon", "mailer",
    "reminders", "reminder", "receipts", "invoice", "invoices", "statements", "security", "account", "accounts",
];

fn machine_local(local: &str) -> bool {
    let l = local.split('+').next().unwrap_or(local);
    MACHINE_LOCALS.contains(&l)
        || l.starts_with("noreply")
        || l.starts_with("no-reply")
        || l.starts_with("donotreply")
        || l.starts_with("bounce")
        || l.ends_with("-noreply")
        || l.ends_with("_noreply")
        || l.ends_with("-notifications")
}

/// A DMARC aggregate report (RFC 7489 12.2.4) or a TLS-RPT report (RFC 8460
/// 5.3): "Report Domain: example.com Submitter: google.com Report-ID: …", or
/// a report of type tlsrpt.
pub fn is_mail_report(subject: &str, content_type: Option<&str>) -> bool {
    let subject = subject.trim().to_lowercase();
    let tlsrpt = content_type.is_some_and(|c| {
        let c = c.to_lowercase();
        c.contains("multipart/report") && c.contains("tlsrpt")
    });
    tlsrpt || (subject.starts_with("report domain:") && subject.contains("submitter:"))
}

pub fn classify(s: &Signals) -> Kind {
    if is_mail_report(s.subject, s.content_type) {
        return Kind::Report;
    }
    let from = s.from_email.trim().to_lowercase();
    let local = from.split('@').next().unwrap_or("");
    let subject = s.subject.to_lowercase();
    let has = |v: Option<&str>| v.map(|x| !x.trim().is_empty()).unwrap_or(false);

    // Delivery failures: a report, from the mail system, with an empty return path.
    let report = s.content_type.map(|c| c.to_lowercase().contains("multipart/report")).unwrap_or(false);
    let null_return = s.return_path.map(|r| r.trim().trim_matches(|c| c == '<' || c == '>').is_empty()).unwrap_or(false);
    if (report && (null_return || local == "mailer-daemon" || local == "postmaster"))
        || ((local == "mailer-daemon" || local == "postmaster")
            && (subject.starts_with("undeliver") || subject.contains("delivery") || subject.contains("failure") || subject.contains("returned")))
    {
        return Kind::Bounce;
    }

    // Strong signals: the sending software says so (RFC 3834, list headers).
    let auto_submitted = s.auto_submitted.map(|v| !v.trim().eq_ignore_ascii_case("no") && !v.trim().is_empty()).unwrap_or(false);
    let precedence = s
        .precedence
        .map(|p| matches!(p.trim().to_lowercase().as_str(), "bulk" | "list" | "junk" | "auto_reply"))
        .unwrap_or(false);
    if auto_submitted || precedence || has(s.list_id) || report {
        return Kind::Auto;
    }

    // Weaker signals: overruled when the team has written to this address.
    let weak = machine_local(local)
        || has(s.list_unsubscribe)
        || has(s.feedback_id)
        || has(s.auto_response_suppress)
        || s.bulk_sender_header
        || null_return;
    if weak && !s.we_wrote_to_them {
        return Kind::Auto;
    }
    Kind::Human
}

/// Where the quoted part of a reply starts (in a one-line preview).
const QUOTE_MARKERS: &[&str] = &[
    " wrote:", "írta:", "írta (", "schrieb:", "-----", "________", "from:", "feladó:", "von:", "sent from my",
    "küldve az", "von meinem", "get outlook", "\n>", " > ",
];

/// The words of a reply before the quoted mail and the signature.
pub fn own_text(preview: &str) -> String {
    let lower = preview.to_lowercase();
    let mut cut = lower.len();
    for m in QUOTE_MARKERS {
        if let Some(i) = lower.find(m) {
            cut = cut.min(i);
        }
    }
    let mut text = &lower[..cut];
    // "On Tue, 5 Dec 2026 at 10:00, Anna <a@b.c> wrote:" → drop the "On …" lead-in.
    if cut < lower.len() {
        for lead in [" on ", " am ", " le "] {
            if let Some(i) = text.rfind(lead) {
                if text.len() - i < 160 {
                    text = &text[..i];
                    break;
                }
            }
        }
        // Hungarian Gmail: "2026. dec. 5., k 10:00 Anna <…> ezt írta" → drop from the year.
        if let Some(i) = text.rfind(" 20") {
            if text[i + 1..].chars().take(5).collect::<String>().ends_with('.') && text.len() - i < 160 {
                text = &text[..i];
            }
        }
    }
    // Signature separator.
    if let Some(i) = text.find("-- ") {
        text = &text[..i];
    }
    text.trim().to_string()
}

const THANKS: &[&str] = &[
    "thank", "thanks", "thx", "ty", "cheers", "great", "perfect", "ok", "okay", "got it", "received", "noted",
    "appreciated", "appreciate", "awesome", "wonderful", "excellent", "sounds good", "all good", "will do",
    "köszönöm", "köszönjük", "köszi", "kösz", "köszönet", "rendben", "oké", "szuper", "tökéletes",
    "megkaptam", "megkaptuk", "nagyszerű", "remek", "király",
    "danke", "vielen dank", "besten dank", "alles klar", "super", "perfekt", "erhalten", "passt",
];
const ASKS: &[&str] = &[
    "please", "pls", "could you", "can you", "would you", "let me know", "when ", "how ", "what ", "why ", "need",
    "kérem", "kérlek", "kérjük", "tudná", "tudnál", "mikor", "hogyan", "miért", "szükség",
    "bitte", "könnten sie", "können sie", "wann", "wie ", "warum", "brauche",
];

/// A short reply that only thanks or confirms: it needs no answer.
pub fn is_closing(preview: &str) -> bool {
    let text = own_text(preview);
    if text.is_empty() || text.contains('?') || text.split_whitespace().count() > 25 {
        return false;
    }
    let words: Vec<String> = text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect();
    let padded = format!(" {} ", words.join(" "));
    THANKS.iter().any(|w| padded.contains(&format!(" {w} "))) && !ASKS.iter().any(|a| padded.contains(&format!(" {a}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sig<'a>(from: &'a str, subject: &'a str) -> Signals<'a> {
        Signals { from_email: from, subject, ..Default::default() }
    }

    #[test]
    fn mail_reports() {
        assert!(is_mail_report("Report domain: poposta.com Submitter: google.com Report-ID: 4683603571", None));
        assert!(is_mail_report("Report Domain: poposta.com Submitter: google.com Report-ID: <2026.12.05T00.00.00Z+poposta.com@google.com>", None));
        assert!(is_mail_report("TLS report", Some("multipart/report; report-type=\"tlsrpt\"; boundary=x")));
        assert!(!is_mail_report("Your weekly report", Some("multipart/report; report-type=delivery-status")));
    }

    #[test]
    fn people_and_machines() {
        assert_eq!(classify(&sig("anna@example.com", "Question about the invoice")), Kind::Human);
        assert_eq!(classify(&sig("no-reply@accounts.google.com", "Security alert")), Kind::Auto);
        assert_eq!(classify(&sig("notifications@github.com", "Re: [x] PR")), Kind::Auto);
        let list = Signals { list_id: Some("<dev.lists.example.org>"), ..sig("bob@example.org", "Re: release") };
        assert_eq!(classify(&list), Kind::Auto);
        let rfc3834 = Signals { auto_submitted: Some("auto-replied"), ..sig("bob@example.org", "Out of office") };
        assert_eq!(classify(&rfc3834), Kind::Auto);
        let no = Signals { auto_submitted: Some("no"), ..sig("bob@example.org", "Hi") };
        assert_eq!(classify(&no), Kind::Human);
        // A person behind a newsletter tool we talk to stays a person.
        let unsub = Signals { list_unsubscribe: Some("<mailto:u@x>"), we_wrote_to_them: true, ..sig("ceo@partner.com", "Offer") };
        assert_eq!(classify(&unsub), Kind::Human);
        let unsub2 = Signals { list_unsubscribe: Some("<mailto:u@x>"), ..sig("hello@shop.com", "Sale") };
        assert_eq!(classify(&unsub2), Kind::Auto);
    }

    #[test]
    fn bounces() {
        let b = Signals { content_type: Some("multipart/report; report-type=delivery-status"), return_path: Some("<>"), ..sig("mailer-daemon@poposta.com", "Undelivered Mail") };
        assert_eq!(classify(&b), Kind::Bounce);
        assert_eq!(classify(&sig("mailer-daemon@googlemail.com", "Delivery Status Notification (Failure)")), Kind::Bounce);
    }

    #[test]
    fn closings() {
        assert!(is_closing("Thank you!"));
        assert!(is_closing("Thanks, got it. On Tue, 5 Dec 2026 at 10:00, Info <info@poposta.com> wrote: > Here is the file"));
        assert!(is_closing("Köszönöm szépen! 2026. dec. 5., k 10:00 Info <info@poposta.com> ezt írta: > Szia"));
        assert!(is_closing("Vielen Dank, alles klar. Am Di., 5. Dez. 2026 um 10:00 schrieb Info: > Hallo"));
        assert!(is_closing("Perfect, thanks -- Anna Kovacs CEO"));
        assert!(!is_closing("Thanks! Could you also send the invoice?"));
        assert!(!is_closing("Thanks, but when will it arrive"));
        assert!(!is_closing("Hello, I would like to order 3 chairs for the office."));
        assert!(!is_closing("Köszönöm, kérem küldje el a számlát is."));
        assert!(!is_closing(""));
    }
}

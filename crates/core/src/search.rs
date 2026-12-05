//! Gmail-style search operators: from:, to:, subject:, has:attachment, in:,
//! label:, is:unread / is:read / is:starred, before:, after:, plus free text.
//! The server translates the parsed query into a JMAP Email/query filter.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SearchQuery {
    pub text: Vec<String>,
    /// Words that must not appear ("-word").
    pub not_text: Vec<String>,
    pub from: Vec<String>,
    pub to: Vec<String>,
    pub subject: Vec<String>,
    pub has_attachment: bool,
    pub location: Option<Location>,
    pub labels: Vec<String>,
    pub unread: Option<bool>,
    pub starred: Option<bool>,
    /// YYYY-MM-DD or YYYY/MM/DD.
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Location {
    Inbox,
    Sent,
    Drafts,
    Spam,
    Trash,
    Anywhere,
}

impl SearchQuery {
    pub fn is_empty(&self) -> bool {
        *self == SearchQuery::default()
    }
}

/// Splits on whitespace but keeps "quoted phrases" and op:"quoted values" together.
fn tokens(q: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in q.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn date(v: &str) -> Option<String> {
    let v = v.replace('/', "-");
    let parts: Vec<&str> = v.split('-').collect();
    if parts.len() == 3 && parts[0].len() == 4 && parts.iter().all(|p| p.chars().all(|c| c.is_ascii_digit())) {
        Some(format!("{}-{:0>2}-{:0>2}", parts[0], parts[1], parts[2]))
    } else {
        None
    }
}

pub fn parse(q: &str) -> SearchQuery {
    let mut s = SearchQuery::default();
    for tok in tokens(q) {
        if let Some(word) = tok.strip_prefix('-').filter(|w| !w.is_empty() && !w.contains(':')) {
            s.not_text.push(word.to_string());
            continue;
        }
        let Some((op, val)) = tok.split_once(':') else {
            s.text.push(tok);
            continue;
        };
        let val = val.trim().to_string();
        if val.is_empty() {
            s.text.push(tok.clone());
            continue;
        }
        match op.to_lowercase().as_str() {
            "from" => s.from.push(val),
            "to" | "cc" => s.to.push(val),
            "subject" => s.subject.push(val),
            "has" if val.eq_ignore_ascii_case("attachment") => s.has_attachment = true,
            "in" => {
                s.location = Some(match val.to_lowercase().as_str() {
                    "inbox" => Location::Inbox,
                    "sent" => Location::Sent,
                    "drafts" | "draft" => Location::Drafts,
                    "spam" | "junk" => Location::Spam,
                    "trash" | "bin" => Location::Trash,
                    "anywhere" | "all" => Location::Anywhere,
                    _ => {
                        s.labels.push(val);
                        continue;
                    }
                })
            }
            "label" => s.labels.push(val),
            "is" => match val.to_lowercase().as_str() {
                "unread" => s.unread = Some(true),
                "read" => s.unread = Some(false),
                "starred" => s.starred = Some(true),
                "unstarred" => s.starred = Some(false),
                _ => s.text.push(tok.clone()),
            },
            "before" | "older" => s.before = date(&val),
            "after" | "newer" => s.after = date(&val),
            _ => s.text.push(tok.clone()),
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operators() {
        let q = parse(r#"from:maya "website refresh" has:attachment is:unread label:Clients before:2026/12/01 in:anywhere"#);
        assert_eq!(q.from, vec!["maya"]);
        assert_eq!(q.text, vec!["website refresh"]);
        assert!(q.has_attachment);
        assert_eq!(q.unread, Some(true));
        assert_eq!(q.labels, vec!["Clients"]);
        assert_eq!(q.before.as_deref(), Some("2026-12-01"));
        assert_eq!(q.location, Some(Location::Anywhere));
    }

    #[test]
    fn unknown_ops_are_text() {
        let q = parse("foo:bar hello in:invoices");
        assert_eq!(q.text, vec!["foo:bar", "hello"]);
        assert_eq!(q.labels, vec!["invoices"]);
        assert!(parse("  ").is_empty());
    }

    #[test]
    fn excluded_words() {
        let q = parse("invoice -draft -\"old offer\"");
        assert_eq!(q.text, vec!["invoice"]);
        assert_eq!(q.not_text, vec!["draft", "old offer"]);
    }
}

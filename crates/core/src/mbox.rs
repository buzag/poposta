//! Reading an mbox file (Google Takeout's Gmail export) and turning Gmail's
//! labels into PoPosta's places: Inbox, Sent, Spam, Trash, Starred and labels.
//!
//! The reader streams: a Takeout file can be many gigabytes, so only one
//! message is in memory at a time. Messages are kept as raw bytes because
//! mail is not always valid UTF-8.

use std::io::{self, BufRead};

/// One message of the file: the "From " line that started it and the message
/// itself, with the mbox escaping (">From ") undone.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub from_line: String,
    pub raw: Vec<u8>,
}

pub struct Reader<R> {
    inner: R,
    /// The "From " line that ended the previous message and starts the next.
    next_from: Option<String>,
    done: bool,
}

impl<R: BufRead> Reader<R> {
    pub fn new(inner: R) -> Self {
        Reader { inner, next_from: None, done: false }
    }

    fn line(&mut self, buf: &mut Vec<u8>) -> io::Result<bool> {
        buf.clear();
        Ok(self.inner.read_until(b'\n', buf)? > 0)
    }
}

fn is_separator(line: &[u8]) -> bool {
    line.starts_with(b"From ")
}

fn text_line(line: &[u8]) -> String {
    String::from_utf8_lossy(line).trim_end_matches(['\r', '\n']).to_string()
}

/// mbox puts a blank line between messages; it is not part of the message.
fn drop_trailing_blank(raw: &mut Vec<u8>) {
    let mut end = raw.len();
    if end == 0 || raw[end - 1] != b'\n' {
        return;
    }
    end -= 1;
    if end > 0 && raw[end - 1] == b'\r' {
        end -= 1;
    }
    if end == 0 || raw[end - 1] == b'\n' {
        raw.truncate(end);
    }
}

impl<R: BufRead> Iterator for Reader<R> {
    type Item = io::Result<Message>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let mut buf = Vec::new();
        let from_line = match self.next_from.take() {
            Some(l) => l,
            None => loop {
                // Anything before the first "From " line is not a message.
                match self.line(&mut buf) {
                    Err(e) => return Some(Err(e)),
                    Ok(false) => {
                        self.done = true;
                        return None;
                    }
                    Ok(true) if is_separator(&buf) => break text_line(&buf),
                    Ok(true) => {}
                }
            },
        };
        let mut raw = Vec::new();
        loop {
            match self.line(&mut buf) {
                Err(e) => return Some(Err(e)),
                Ok(false) => {
                    self.done = true;
                    break;
                }
                Ok(true) if is_separator(&buf) => {
                    self.next_from = Some(text_line(&buf));
                    break;
                }
                Ok(true) => {
                    // mboxrd: ">From " and ">>From " lose one ">".
                    let quoted = buf.iter().take_while(|&&b| b == b'>').count();
                    if quoted > 0 && buf[quoted..].starts_with(b"From ") {
                        raw.extend_from_slice(&buf[1..]);
                    } else {
                        raw.extend_from_slice(&buf);
                    }
                }
            }
        }
        drop_trailing_blank(&mut raw);
        Some(Ok(Message { from_line, raw }))
    }
}

/// The first header called `name` (any case), unfolded, as text.
pub fn header(raw: &[u8], name: &str) -> Option<String> {
    let mut found: Option<String> = None;
    for line in raw.split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            break;
        }
        let folded = line[0] == b' ' || line[0] == b'\t';
        match (&mut found, folded) {
            (Some(v), true) => {
                v.push(' ');
                v.push_str(String::from_utf8_lossy(line).trim());
            }
            (Some(_), false) => break,
            (None, false) => {
                let text = String::from_utf8_lossy(line);
                if let Some((k, v)) = text.split_once(':') {
                    if k.trim().eq_ignore_ascii_case(name) {
                        found = Some(v.trim().to_string());
                    }
                }
            }
            (None, true) => {}
        }
    }
    found
}

/// The Message-ID without angle brackets, as JMAP reports it.
pub fn message_id(raw: &[u8]) -> Option<String> {
    let v = header(raw, "Message-ID")?;
    let v = v.trim().trim_start_matches('<').trim_end_matches('>').trim();
    (!v.is_empty()).then(|| v.to_string())
}

/// The date part of a Gmail "From " line: "From 1789…@xxx Wed Mar 13 08:04:17 +0000 2019".
pub fn from_line_date(from_line: &str) -> Option<&str> {
    let rest = from_line.strip_prefix("From ")?.trim_start();
    let (_, date) = rest.split_once(' ')?;
    let date = date.trim();
    (!date.is_empty()).then_some(date)
}

/// Gmail's X-Gmail-Labels value: comma-separated, names with a comma are
/// quoted, names outside ASCII are RFC 2047 encoded words.
pub fn gmail_labels(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in value.chars() {
        match c {
            '"' => quoted = !quoted,
            ',' if !quoted => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out.into_iter().map(|l| decode_words(l.trim())).filter(|l| !l.is_empty()).collect()
}

/// Where a Gmail message goes in a PoPosta mailbox.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Placement {
    pub inbox: bool,
    pub sent: bool,
    pub draft: bool,
    pub chat: bool,
    pub spam: bool,
    pub trash: bool,
    pub starred: bool,
    pub unread: bool,
    /// Labels the person made, in the order Gmail lists them.
    pub labels: Vec<String>,
}

/// Longest label name PoPosta accepts.
pub const MAX_LABEL: usize = 60;

pub fn placement(labels: &[String]) -> Placement {
    let mut p = Placement::default();
    for l in labels {
        match l.to_lowercase().as_str() {
            "inbox" => p.inbox = true,
            "sent" => p.sent = true,
            "draft" | "drafts" => p.draft = true,
            "chat" => p.chat = true,
            "spam" => p.spam = true,
            "trash" => p.trash = true,
            "starred" => p.starred = true,
            "unread" => p.unread = true,
            // Gmail's own markers and tabs have no place in PoPosta.
            "important" | "opened" | "archived" => {}
            lower if lower.starts_with("category ") || lower.starts_with("imap_") => {}
            _ => {
                let name: String = l.chars().take(MAX_LABEL).collect();
                let name = name.trim().to_string();
                if !name.is_empty() && !p.labels.iter().any(|x| x.eq_ignore_ascii_case(&name)) {
                    p.labels.push(name);
                }
            }
        }
    }
    p
}

/// Decodes RFC 2047 encoded words (UTF-8, US-ASCII and Latin-1); others stay as written.
pub fn decode_words(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    let mut last_was_word = false;
    while let Some(start) = rest.find("=?") {
        let (before, tail) = rest.split_at(start);
        match decode_word(tail) {
            Some((text, used)) => {
                // Whitespace between two encoded words is not part of the text.
                if !(last_was_word && before.trim().is_empty()) {
                    out.push_str(before);
                }
                out.push_str(&text);
                rest = &tail[used..];
                last_was_word = true;
            }
            None => {
                out.push_str(before);
                out.push_str("=?");
                rest = &tail[2..];
                last_was_word = false;
            }
        }
    }
    out.push_str(rest);
    out
}

/// One "=?charset?X?text?=" at the start of `s`: the text and the bytes used.
fn decode_word(s: &str) -> Option<(String, usize)> {
    let inner = s.strip_prefix("=?")?;
    let mut parts = inner.splitn(3, '?');
    let charset = parts.next()?.to_lowercase();
    let encoding = parts.next()?.to_ascii_uppercase();
    let tail = parts.next()?;
    let end = tail.find("?=")?;
    let text = &tail[..end];
    let used = 2 + charset.len() + 1 + encoding.len() + 1 + end + 2;
    let bytes = match encoding.as_str() {
        "B" => base64(text)?,
        "Q" => q_decode(text)?,
        _ => return None,
    };
    let charset = charset.split('*').next().unwrap_or("");
    let decoded = match charset {
        "utf-8" | "us-ascii" => String::from_utf8_lossy(&bytes).into_owned(),
        "iso-8859-1" | "latin1" => bytes.iter().map(|&b| b as char).collect(),
        _ => return None,
    };
    Some((decoded, used))
}

fn q_decode(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'_' => out.push(b' '),
            b'=' => {
                let hex = s.get(i + 1..i + 3)?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 2;
            }
            c => out.push(c),
        }
        i += 1;
    }
    Some(out)
}

fn base64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(file: &str) -> Vec<Message> {
        Reader::new(file.as_bytes()).collect::<io::Result<Vec<_>>>().unwrap()
    }

    #[test]
    fn splits_messages_and_unescapes() {
        let file = "From 1@xxx Wed Mar 13 08:04:17 +0000 2019\r\n\
                    X-Gmail-Labels: Inbox\r\nSubject: one\r\n\r\nHello\r\n>From the start\r\n>>From quoted\r\n\r\n\
                    From 2@xxx Thu Mar 14 09:00:00 +0000 2019\n\
                    Subject: two\n\nBye\n";
        let m = read(file);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].from_line, "From 1@xxx Wed Mar 13 08:04:17 +0000 2019");
        assert_eq!(
            String::from_utf8(m[0].raw.clone()).unwrap(),
            "X-Gmail-Labels: Inbox\r\nSubject: one\r\n\r\nHello\r\nFrom the start\r\n>From quoted\r\n"
        );
        assert_eq!(String::from_utf8(m[1].raw.clone()).unwrap(), "Subject: two\n\nBye\n");
    }

    #[test]
    fn empty_and_junk_files() {
        assert!(read("").is_empty());
        assert!(read("not an mbox\n").is_empty());
    }

    #[test]
    fn headers_unfold_and_stop_at_body() {
        let raw = b"Subject: a\r\n long one\r\nMessage-ID: <abc@x>\r\n\r\nMessage-ID: <body@x>\r\n";
        assert_eq!(header(raw, "subject").as_deref(), Some("a long one"));
        assert_eq!(message_id(raw).as_deref(), Some("abc@x"));
        assert_eq!(message_id(b"Subject: x\n\n"), None);
    }

    #[test]
    fn from_line_dates() {
        assert_eq!(from_line_date("From 1@xxx Wed Mar 13 08:04:17 +0000 2019"), Some("Wed Mar 13 08:04:17 +0000 2019"));
        assert_eq!(from_line_date("From x"), None);
    }

    #[test]
    fn labels_quotes_and_encoded_words() {
        assert_eq!(
            gmail_labels(r#"Inbox,"Clients, big",Category Updates,=?UTF-8?Q?Sz=C3=A1ml=C3=A1k?=, Opened"#),
            vec!["Inbox", "Clients, big", "Category Updates", "Számlák", "Opened"]
        );
        assert_eq!(decode_words("=?UTF-8?B?w6lr?= =?UTF-8?B?w6lr?="), "ékék");
        assert_eq!(decode_words("plain =?x"), "plain =?x");
    }

    #[test]
    fn places() {
        let l = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let p = placement(&l(&["Inbox", "Starred", "Unread", "Important", "Category Social", "Work", "work", "IMAP_Junk"]));
        assert!(p.inbox && p.starred && p.unread && !p.sent);
        assert_eq!(p.labels, vec!["Work"]);
        let p = placement(&l(&["Sent", "Opened"]));
        assert!(p.sent && !p.inbox && p.labels.is_empty());
        let long = "x".repeat(80);
        assert_eq!(placement(&l(&[&long])).labels[0].len(), MAX_LABEL);
    }
}

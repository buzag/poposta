//! Reply recipients. Reply all is the default; the inbox's own addresses,
//! aliases and their plus variants are always dropped.

use poposta_api_types::Address;

pub struct OwnAddresses<'a> {
    pub addresses: &'a [String],
}

impl OwnAddresses<'_> {
    pub fn contains(&self, email: &str) -> bool {
        let e = normalize(email);
        self.addresses.iter().any(|a| normalize(a) == e)
    }

    /// The own address (or alias) this mail was sent to, used as the default From.
    pub fn matching<'b>(&self, recipients: impl Iterator<Item = &'b Address>) -> Option<String> {
        for r in recipients {
            let n = normalize(&r.email);
            if let Some(a) = self.addresses.iter().find(|a| normalize(a) == n) {
                return Some(a.clone());
            }
        }
        None
    }
}

/// Lowercase and strip "+detail" from the local part.
pub fn normalize(email: &str) -> String {
    let email = email.trim().to_lowercase();
    match email.split_once('@') {
        Some((local, domain)) => {
            let local = local.split('+').next().unwrap_or(local);
            format!("{local}@{domain}")
        }
        None => email,
    }
}

pub struct ReplyInput<'a> {
    pub from: &'a Address,
    pub reply_to: &'a [Address],
    pub to: &'a [Address],
    pub cc: &'a [Address],
    /// Whether the message being replied to was sent by the inbox itself.
    pub is_own_message: bool,
}

pub struct Recipients {
    pub to: Vec<String>,
    pub cc: Vec<String>,
}

fn push_unique(list: &mut Vec<String>, seen: &mut Vec<String>, email: &str, own: &OwnAddresses) {
    let n = normalize(email);
    if email.is_empty() || own.contains(email) || seen.contains(&n) {
        return;
    }
    seen.push(n);
    list.push(email.trim().to_string());
}

pub fn reply_all(msg: &ReplyInput, own: &OwnAddresses) -> Recipients {
    let mut seen = Vec::new();
    let mut to = Vec::new();
    let mut cc = Vec::new();
    if msg.is_own_message {
        // Replying to our own sent mail: keep its recipients.
        for a in msg.to {
            push_unique(&mut to, &mut seen, &a.email, own);
        }
    } else if !msg.reply_to.is_empty() {
        for a in msg.reply_to {
            push_unique(&mut to, &mut seen, &a.email, own);
        }
    } else {
        push_unique(&mut to, &mut seen, &msg.from.email, own);
    }
    if !msg.is_own_message {
        for a in msg.to {
            push_unique(&mut cc, &mut seen, &a.email, own);
        }
    }
    for a in msg.cc {
        push_unique(&mut cc, &mut seen, &a.email, own);
    }
    if to.is_empty() && !cc.is_empty() {
        to.push(cc.remove(0));
    }
    Recipients { to, cc }
}

pub fn reply_sender(msg: &ReplyInput, own: &OwnAddresses) -> Recipients {
    let mut seen = Vec::new();
    let mut to = Vec::new();
    if msg.is_own_message {
        for a in msg.to {
            push_unique(&mut to, &mut seen, &a.email, own);
        }
    } else if !msg.reply_to.is_empty() {
        for a in msg.reply_to {
            push_unique(&mut to, &mut seen, &a.email, own);
        }
    } else {
        push_unique(&mut to, &mut seen, &msg.from.email, own);
    }
    Recipients { to, cc: vec![] }
}

/// Splits a comma/semicolon separated recipient field into addresses.
pub fn parse_list(field: &str) -> Vec<Address> {
    field
        .split([',', ';', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter_map(|s| {
            if let Some((lt, gt)) = s.rfind('<').zip(s.rfind('>')).filter(|(lt, gt)| lt < gt) {
                let email = s[lt + 1..gt].trim();
                let name = s[..lt].trim().trim_matches('"').trim();
                valid(email).then(|| Address {
                    name: (!name.is_empty()).then(|| name.to_string()),
                    email: email.to_string(),
                })
            } else {
                valid(s).then(|| Address { name: None, email: s.to_string() })
            }
        })
        .collect()
}

pub fn valid(email: &str) -> bool {
    match email.split_once('@') {
        Some((l, d)) => !l.is_empty() && d.contains('.') && !email.contains(char::is_whitespace),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(e: &str) -> Address {
        Address { name: None, email: e.into() }
    }

    #[test]
    fn reply_all_drops_own_addresses() {
        let own_list = vec!["hello@studio.co".to_string(), "hi@studio.co".to_string()];
        let own = OwnAddresses { addresses: &own_list };
        let from = a("maya@example.com");
        let to = vec![a("hello+invoices@studio.co"), a("oliver@example.com")];
        let cc = vec![a("HI@studio.co"), a("maya@example.com"), a("sam@example.com")];
        let r = reply_all(&ReplyInput { from: &from, reply_to: &[], to: &to, cc: &cc, is_own_message: false }, &own);
        assert_eq!(r.to, vec!["maya@example.com"]);
        assert_eq!(r.cc, vec!["oliver@example.com", "sam@example.com"]);
        assert_eq!(own.matching(to.iter()), Some("hello@studio.co".into()));
    }

    #[test]
    fn reply_to_own_sent_mail_keeps_recipients() {
        let own_list = vec!["hello@studio.co".to_string()];
        let own = OwnAddresses { addresses: &own_list };
        let from = a("hello@studio.co");
        let to = vec![a("maya@example.com")];
        let r = reply_sender(&ReplyInput { from: &from, reply_to: &[], to: &to, cc: &[], is_own_message: true }, &own);
        assert_eq!(r.to, vec!["maya@example.com"]);
    }

    #[test]
    fn parses_lists() {
        let l = parse_list("Maya <maya@example.com>, oliver@example.com; bad, ");
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].name.as_deref(), Some("Maya"));
        assert_eq!(l[1].email, "oliver@example.com");
    }
}

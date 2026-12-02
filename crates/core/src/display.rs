//! Avatars, initials and subject/body helpers shared by every client.

pub const AVATAR_COLORS: [&str; 6] = ["blue", "lilac", "peach", "green", "gold", "rose"];

/// "Maya Patel" -> "MP", "support@x.com" -> "SU".
pub fn initials(name_or_email: &str) -> String {
    let base = name_or_email.split('@').next().unwrap_or("").trim();
    let words: Vec<&str> = base
        .split(|c: char| c.is_whitespace() || c == '.' || c == '_' || c == '-')
        .filter(|w| !w.is_empty())
        .collect();
    let mut out = String::new();
    match words.len() {
        0 => out.push('?'),
        1 => out.extend(words[0].chars().take(2)),
        _ => {
            out.extend(words[0].chars().take(1));
            out.extend(words[words.len() - 1].chars().take(1));
        }
    }
    out.to_uppercase()
}

/// Stable avatar colour for an address.
pub fn avatar_color(key: &str) -> &'static str {
    let mut h: u32 = 2166136261;
    for b in key.to_lowercase().bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(16777619);
    }
    AVATAR_COLORS[(h as usize) % AVATAR_COLORS.len()]
}

/// Strips any number of leading "Re:", "Fwd:", "Fw:", "AW:", "Vá:" prefixes.
pub fn base_subject(subject: &str) -> String {
    let mut s = subject.trim();
    loop {
        let lower = s.to_lowercase();
        let mut stripped = false;
        for p in ["re:", "fwd:", "fw:", "aw:", "vá:", "va:", "sv:", "wg:"] {
            if lower.starts_with(p) {
                s = s[p.len()..].trim_start();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    s.to_string()
}

pub fn reply_subject(subject: &str) -> String {
    let base = base_subject(subject);
    if base.is_empty() {
        "Re:".into()
    } else {
        format!("Re: {base}")
    }
}

pub fn forward_subject(subject: &str) -> String {
    format!("Fwd: {}", base_subject(subject))
}

pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// Plain text (as typed in the composer) to simple HTML paragraphs.
pub fn text_to_html(text: &str) -> String {
    let mut html = String::from("<div style=\"font-family:Inter,Arial,sans-serif;font-size:14px;line-height:1.5\">");
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            html.push_str("<br>");
        }
        html.push_str(&linkify(&escape_html(line)));
    }
    html.push_str("</div>");
    html
}

fn linkify(escaped: &str) -> String {
    let mut out = String::new();
    for (i, word) in escaped.split(' ').enumerate() {
        if i > 0 {
            out.push(' ');
        }
        if (word.starts_with("https://") || word.starts_with("http://")) && word.len() > 8 {
            out.push_str(&format!("<a href=\"{word}\">{word}</a>"));
        } else {
            out.push_str(word);
        }
    }
    out
}

/// Rough HTML to text for previews and signatures (not a sanitiser).
pub fn html_to_text(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    let mut tag = String::new();
    for c in html.chars() {
        match c {
            '<' => {
                in_tag = true;
                tag.clear();
            }
            '>' if in_tag => {
                in_tag = false;
                let t = tag.trim_start_matches('/').to_lowercase();
                let name = t.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
                if matches!(name, "br" | "p" | "div" | "li" | "tr" | "h1" | "h2" | "h3") && !out.ends_with('\n') {
                    out.push('\n');
                }
            }
            _ if in_tag => tag.push(c),
            _ => out.push(c),
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials_work() {
        assert_eq!(initials("Maya Patel"), "MP");
        assert_eq!(initials("support@studionorth.co"), "SU");
        assert_eq!(initials("oliver.reed@example.com"), "OR");
        assert_eq!(initials(""), "?");
    }

    #[test]
    fn subjects() {
        assert_eq!(base_subject("Re: RE: Fwd: Hello"), "Hello");
        assert_eq!(reply_subject("Re: Website"), "Re: Website");
        assert_eq!(reply_subject("Website"), "Re: Website");
        assert_eq!(forward_subject("Re: Website"), "Fwd: Website");
    }

    #[test]
    fn text_html_roundtrip() {
        let h = text_to_html("Hi <Maya>\nsee https://x.test/a");
        assert!(h.contains("Hi &lt;Maya&gt;<br>"));
        assert!(h.contains("<a href=\"https://x.test/a\">"));
        assert_eq!(html_to_text("<p>Hi&nbsp;there</p><p>Bye</p>"), "Hi there\nBye");
    }

    #[test]
    fn colors_are_stable() {
        assert_eq!(avatar_color("a@b.c"), avatar_color("A@B.C"));
    }
}

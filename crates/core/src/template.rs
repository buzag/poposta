//! Email templates: name rules, when a template counts as empty, and how
//! inserting one fills a message.

use crate::display;

pub const MAX_NAME: usize = 100;
pub const MAX_SUBJECT: usize = 500;
/// Rich text; generous because pasted formatting is verbose.
pub const MAX_BODY: usize = 200_000;

/// Trims and collapses whitespace; names are shown in a menu, so one line.
pub fn clean_name(name: &str) -> Result<String, &'static str> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return Err("Give the template a name");
    }
    if name.chars().count() > MAX_NAME {
        return Err("The template name is too long (at most 100 characters)");
    }
    Ok(name)
}

pub fn clean_subject(subject: &str) -> Result<String, &'static str> {
    let subject = subject.split_whitespace().collect::<Vec<_>>().join(" ");
    if subject.chars().count() > MAX_SUBJECT {
        return Err("The template subject is too long");
    }
    Ok(subject)
}

/// No visible text and no picture: what an empty editor holds
/// ("<div><br></div>", "&nbsp;" and the like).
pub fn is_blank_html(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    if lower.contains("<img") || lower.contains("<hr") {
        return false;
    }
    display::html_to_text(html).chars().all(|c| c.is_whitespace() || c == '\u{a0}')
}

/// The subject a message gets when a template is inserted: the template's,
/// but only if the message has none yet (a reply keeps its "Re: …").
pub fn subject_to_fill(current: &str, template: &str) -> Option<String> {
    let template = template.trim();
    (current.trim().is_empty() && !template.is_empty()).then(|| template.to_string())
}

/// Finds a template by id, or else by name (any case). `items` are
/// (id, name, personal). A name used by both a team and a personal template
/// needs the id, so a bot never applies the wrong one.
pub fn pick<'a>(items: &'a [(String, String, bool)], reference: &str) -> Result<&'a (String, String, bool), String> {
    let reference = reference.trim();
    if let Some(t) = items.iter().find(|t| t.0 == reference) {
        return Ok(t);
    }
    let wanted = reference.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let found: Vec<_> = items.iter().filter(|t| t.1.to_lowercase() == wanted).collect();
    match found.as_slice() {
        [one] => Ok(one),
        [] => Err(format!("No template \"{reference}\" in this mailbox")),
        _ => Err(format!("More than one template is called \"{reference}\": use its template_id")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(clean_name("  Refund   policy \n").unwrap(), "Refund policy");
        assert!(clean_name("   ").is_err());
        assert!(clean_name(&"x".repeat(101)).is_err());
        assert_eq!(clean_name(&"é".repeat(100)).unwrap().chars().count(), 100);
        assert_eq!(clean_subject(" Your  order ").unwrap(), "Your order");
    }

    #[test]
    fn blank() {
        assert!(is_blank_html(""));
        assert!(is_blank_html("<div><br></div>"));
        assert!(is_blank_html("<div>&nbsp;</div><p> </p>"));
        assert!(is_blank_html("<div>\u{a0}</div>"));
        assert!(!is_blank_html("<div>Hi</div>"));
        assert!(!is_blank_html("<div><img src=\"/a.png\"></div>"));
    }

    #[test]
    fn subject() {
        assert_eq!(subject_to_fill("", " Welcome "), Some("Welcome".into()));
        assert_eq!(subject_to_fill("Re: Order 12", "Welcome"), None);
        assert_eq!(subject_to_fill("  ", ""), None);
    }

    #[test]
    fn picking() {
        let items = vec![
            ("a1".to_string(), "Refund".to_string(), false),
            ("b2".to_string(), "Thanks".to_string(), false),
            ("c3".to_string(), "thanks".to_string(), true),
        ];
        assert_eq!(pick(&items, "a1").unwrap().0, "a1");
        assert_eq!(pick(&items, " refund ").unwrap().0, "a1");
        assert!(pick(&items, "Thanks").unwrap_err().contains("template_id"));
        assert_eq!(pick(&items, "c3").unwrap().0, "c3");
        assert!(pick(&items, "Nope").unwrap_err().contains("No template"));
    }
}

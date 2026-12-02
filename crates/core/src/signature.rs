//! Shared signatures with {{name}}, {{email}} and {{inbox}} placeholders.

pub struct SignatureContext<'a> {
    pub name: &'a str,
    pub email: &'a str,
    pub inbox: &'a str,
    /// The address the message is sent from.
    pub address: &'a str,
}

/// Placeholders a signature may use, with a short description each.
pub const PLACEHOLDERS: &[(&str, &str)] = &[
    ("{{name}}", "your full name"),
    ("{{first_name}}", "your first name"),
    ("{{email}}", "your personal sign-in email"),
    ("{{inbox}}", "the mailbox's display name"),
    ("{{address}}", "the address the message is sent from"),
];

pub fn render(template: &str, ctx: &SignatureContext) -> String {
    let first = ctx.name.split_whitespace().next().unwrap_or(ctx.name);
    template
        .replace("{{name}}", ctx.name)
        .replace("{{first_name}}", first)
        .replace("{{email}}", ctx.email)
        .replace("{{inbox}}", ctx.inbox)
        .replace("{{address}}", ctx.address)
}

/// Text body with the signature appended under the usual "-- " separator.
pub fn append_text(body: &str, signature: Option<&str>) -> String {
    match signature.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sig) => format!("{}\n\n-- \n{}", body.trim_end(), sig),
        None => body.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders() {
        let ctx = SignatureContext { name: "Alex Morgan", email: "alex@x.co", inbox: "Studio North", address: "hello@x.co" };
        assert_eq!(render("{{name}} · {{inbox}} <{{email}}>", &ctx), "Alex Morgan · Studio North <alex@x.co>");
        assert_eq!(render("{{first_name}} @ {{address}}", &ctx), "Alex @ hello@x.co");
        assert_eq!(append_text("Hi\n", Some("Alex")), "Hi\n\n-- \nAlex");
        assert_eq!(append_text("Hi", Some("  ")), "Hi");
    }
}

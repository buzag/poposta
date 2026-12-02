//! Shared signatures with {{name}}, {{email}} and {{inbox}} placeholders.

pub struct SignatureContext<'a> {
    pub name: &'a str,
    pub email: &'a str,
    pub inbox: &'a str,
}

pub fn render(template: &str, ctx: &SignatureContext) -> String {
    template
        .replace("{{name}}", ctx.name)
        .replace("{{email}}", ctx.email)
        .replace("{{inbox}}", ctx.inbox)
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
        let ctx = SignatureContext { name: "Alex Morgan", email: "alex@x.co", inbox: "Studio North" };
        assert_eq!(render("{{name}} · {{inbox}} <{{email}}>", &ctx), "Alex Morgan · Studio North <alex@x.co>");
        assert_eq!(append_text("Hi\n", Some("Alex")), "Hi\n\n-- \nAlex");
        assert_eq!(append_text("Hi", Some("  ")), "Hi");
    }
}

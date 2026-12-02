//! Plus-address auto-labels: sales+invoices@company.com -> label "invoices".

/// Returns the normalised +detail if `recipient` is a plus address of `base`.
/// The detail is lowercased, limited to letters, digits, '-' and '_', max 40 chars.
pub fn detail_for(base: &str, recipient: &str) -> Option<String> {
    let (base_local, base_domain) = base.split_once('@')?;
    let (local, domain) = recipient.trim().split_once('@')?;
    if !domain.eq_ignore_ascii_case(base_domain) {
        return None;
    }
    let (rl, detail) = local.split_once('+')?;
    if !rl.eq_ignore_ascii_case(base_local) {
        return None;
    }
    normalize_detail(detail)
}

pub fn normalize_detail(detail: &str) -> Option<String> {
    let d = detail.trim().to_lowercase();
    if d.is_empty() || d.chars().count() > 40 {
        return None;
    }
    if !d.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return None;
    }
    Some(d)
}

/// Default cap on labels an inbox may auto-create from plus addresses.
pub const AUTO_CREATE_CAP: i64 = 200;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details() {
        assert_eq!(detail_for("sales@co.com", "sales+Invoices@co.com"), Some("invoices".into()));
        assert_eq!(detail_for("sales@co.com", "SALES+q1-2026@CO.com"), Some("q1-2026".into()));
        assert_eq!(detail_for("sales@co.com", "sales@co.com"), None);
        assert_eq!(detail_for("sales@co.com", "other+x@co.com"), None);
        assert_eq!(detail_for("sales@co.com", "sales+x@other.com"), None);
        assert_eq!(detail_for("sales@co.com", "sales+bad.dot@co.com"), None);
        assert_eq!(normalize_detail(&"a".repeat(41)), None);
    }
}

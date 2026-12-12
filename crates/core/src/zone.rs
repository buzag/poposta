//! DNS records of a mail domain: reading the zone text Stalwart gives and
//! writing it back as a zone file that DNS providers can import (Cloudflare,
//! Hostinger and others take BIND / RFC 1035 files). Stalwart's text has no
//! TTL and spreads long TXT values over several lines, which strict
//! importers reject, so the file is rewritten one record per line.

/// TTL for every record in the written file: an hour, the usual default at
/// DNS providers and short enough to fix a mistake the same day.
pub const TTL: u32 = 3600;

/// The longest string a TXT record can hold (RFC 1035): longer values, such
/// as a 2048-bit RSA DKIM key, are split into several quoted strings.
const TXT_CHUNK: usize = 255;

/// The records in Stalwart's zone text: (name without the final dot, type,
/// value). TXT values are the quoted parts joined.
pub fn parse(zone: &str) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut lines = zone.lines();
    while let Some(line) = lines.next() {
        let mut line = line.trim().to_string();
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        if line.ends_with('(') {
            for more in lines.by_ref() {
                line.push(' ');
                line.push_str(more.trim());
                if more.trim().ends_with(')') {
                    break;
                }
            }
        }
        let mut parts = line.split_whitespace();
        let Some(name) = parts.next() else { continue };
        // Stalwart writes "name IN type"; a TTL before or after the class is
        // read too, so a written file parses back the same.
        let Some(rtype) = parts.by_ref().find(|p| !p.bytes().all(|b| b.is_ascii_digit()) && !p.eq_ignore_ascii_case("IN")) else { continue };
        let rest: Vec<&str> = parts.collect();
        let rest = rest.join(" ");
        let value = if rtype == "TXT" { quoted(&rest) } else { rest.trim().to_string() };
        out.push((name.trim_end_matches('.').to_lowercase(), rtype.to_string(), value));
    }
    out
}

fn quoted(s: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    let mut escaped = false;
    for c in s.chars() {
        match (inside, escaped, c) {
            (true, true, _) => {
                out.push(c);
                escaped = false;
            }
            (true, false, '\\') => escaped = true,
            (_, false, '"') => inside = !inside,
            (true, false, _) => out.push(c),
            _ => {}
        }
    }
    out
}

/// Whether mail for `domain` needs the record to be delivered and trusted
/// (MX, SPF, DKIM, DMARC). The rest add MTA-STS, TLS reports and mail client
/// auto-configuration.
pub fn required(domain: &str, name: &str, rtype: &str, value: &str) -> bool {
    match rtype {
        "MX" => name == domain,
        "TXT" => (name == domain && value.starts_with("v=spf1")) || name.contains("._domainkey.") || name == format!("_dmarc.{domain}"),
        _ => false,
    }
}

/// One record as a zone file line: full name with the final dot, TTL, class.
pub fn line(name: &str, rtype: &str, value: &str) -> String {
    let value = if rtype == "TXT" { txt_strings(value) } else { value.to_string() };
    format!("{}. {TTL} IN {rtype} {value}", name.trim_end_matches('.'))
}

/// A TXT value as quoted strings of at most 255 bytes each, split on
/// character boundaries before quotes and backslashes are escaped.
pub fn txt_strings(value: &str) -> String {
    let mut chunks = Vec::new();
    let mut chunk = String::new();
    for c in value.chars() {
        if chunk.len() + c.len_utf8() > TXT_CHUNK {
            chunks.push(std::mem::take(&mut chunk));
        }
        chunk.push(c);
    }
    if !chunk.is_empty() || chunks.is_empty() {
        chunks.push(chunk);
    }
    chunks.iter().map(|c| format!("\"{}\"", c.replace('\\', "\\\\").replace('"', "\\\""))).collect::<Vec<_>>().join(" ")
}

/// A group of records, as the admin page and the zone file show them.
pub struct Section {
    pub title: &'static str,
    pub records: Vec<(String, String, String)>,
    /// Left out of the zone file (written as comments), shown for reference.
    pub left_out: bool,
}

/// The records of one domain in groups: required, optional, and TLSA (DANE)
/// left out. TLSA records only help on a DNSSEC-signed zone, and they pin
/// the certificate's key, so a copy that isn't updated when the key changes
/// stops mail from senders that check DANE. Empty groups are dropped.
pub fn sections(domain: &str, zone: &str) -> Vec<Section> {
    let domain = domain.trim_end_matches('.').to_lowercase();
    let (req, rest): (Vec<_>, Vec<_>) = parse(zone).into_iter().partition(|(n, t, v)| required(&domain, n, t, v));
    let (tlsa, opt): (Vec<_>, Vec<_>) = rest.into_iter().partition(|(_, t, _)| t == "TLSA");
    [
        Section { title: "Required: mail delivery (MX), SPF, DKIM, DMARC", records: req, left_out: false },
        Section { title: "Optional: MTA-STS, TLS reports, mail client auto-configuration", records: opt, left_out: false },
        Section { title: "DANE (TLSA), not for import: publish only on a DNSSEC-signed zone, and update whenever the certificate key changes", records: tlsa, left_out: true },
    ]
    .into_iter()
    .filter(|s| !s.records.is_empty())
    .collect()
}

/// The records of one domain as an importable zone file: the required ones
/// first, then the optional ones, TLSA as comments (see [`sections`]).
pub fn file(domain: &str, zone: &str) -> String {
    let domain = domain.trim_end_matches('.').to_lowercase();
    let mut out = format!("; DNS records for {domain}, from PoPosta.\n; Import at your DNS provider (BIND zone file). Don't remove unrelated records.\n");
    for s in sections(&domain, zone) {
        out.push_str(&format!("\n; {}\n", s.title));
        for (n, t, v) in &s.records {
            out.push_str(if s.left_out { "; " } else { "" });
            out.push_str(&line(n, t, v));
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZONE: &str = r#"v1-rsa._domainkey.example.com. IN TXT (
    "v=DKIM1; k=rsa; h=sha256; p=MIIBIjAN"
    "BgkqhkiG9w0B"
)
mail.example.com. IN TXT "v=spf1 a -all"
example.com. IN MX 10 mail.example.net.
_dmarc.example.com. IN TXT "v=DMARC1; p=reject; rua=mailto:postmaster@example.com"
_25._tcp.mail.example.com. IN TLSA 3 1 1 53f9599739ca
autoconfig.example.com. IN CNAME mail.example.net.
example.com. IN TXT "v=spf1 mx -all"
"#;

    #[test]
    fn parses_stalwart_zone() {
        let r = parse(ZONE);
        assert_eq!(r[0], ("v1-rsa._domainkey.example.com".into(), "TXT".into(), "v=DKIM1; k=rsa; h=sha256; p=MIIBIjANBgkqhkiG9w0B".into()));
        assert_eq!(r[2], ("example.com".into(), "MX".into(), "10 mail.example.net.".into()));
        assert_eq!(r.len(), 7);
    }

    #[test]
    fn long_txt_split_at_255() {
        let key = "a".repeat(410);
        let s = txt_strings(&key);
        assert_eq!(s, format!("\"{}\" \"{}\"", "a".repeat(255), "a".repeat(155)));
        // Exactly 255 stays one string; an empty value is still a string.
        assert_eq!(txt_strings(&"b".repeat(255)), format!("\"{}\"", "b".repeat(255)));
        assert_eq!(txt_strings(""), "\"\"");
        // Escapes are added after splitting: they don't count to the limit.
        let quoted = format!("{}\"", "c".repeat(254));
        assert_eq!(txt_strings(&quoted), format!("\"{}\\\"\"", "c".repeat(254)));
        // Multi-byte characters are never cut in half.
        let s = txt_strings(&format!("{}é", "d".repeat(254)));
        assert_eq!(s, format!("\"{}\" \"é\"", "d".repeat(254)));
    }

    #[test]
    fn writes_import_ready_file() {
        let f = file("Example.com", ZONE);
        // The records, and the TLSA ones left as comments.
        let lines: Vec<&str> = f.lines().filter(|l| !l.is_empty() && (!l.starts_with(';') || l.starts_with("; _"))).collect();
        assert_eq!(
            lines,
            vec![
                "v1-rsa._domainkey.example.com. 3600 IN TXT \"v=DKIM1; k=rsa; h=sha256; p=MIIBIjANBgkqhkiG9w0B\"",
                "example.com. 3600 IN MX 10 mail.example.net.",
                "_dmarc.example.com. 3600 IN TXT \"v=DMARC1; p=reject; rua=mailto:postmaster@example.com\"",
                "example.com. 3600 IN TXT \"v=spf1 mx -all\"",
                "mail.example.com. 3600 IN TXT \"v=spf1 a -all\"",
                "autoconfig.example.com. 3600 IN CNAME mail.example.net.",
                "; _25._tcp.mail.example.com. 3600 IN TLSA 3 1 1 53f9599739ca",
            ]
        );
        // What the file says, read back, is what Stalwart gave (TLSA aside).
        let back = parse(&f);
        assert_eq!(back.len(), 6);
        assert!(back.iter().all(|r| parse(ZONE).contains(r)));
    }
}

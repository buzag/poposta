//! Extra certificate authorities (POPOSTA_EXTRA_CA_FILE): a PEM file with the
//! root certificates of a private CA, trusted **in addition to** the public
//! ones built into the binary. For servers on a LAN or VPN with an internal
//! certificate: the S3 server of the backups and the sign-in provider.
//!
//! Read once at start. A file that is set but missing or unusable stops the
//! server: going on without it would only show up as a failed backup later.

use anyhow::Context;
use chrono::{DateTime, Utc};
use std::sync::OnceLock;

pub const SETTING: &str = "POPOSTA_EXTRA_CA_FILE";

static LOADED: OnceLock<ExtraCa> = OnceLock::new();

#[derive(Debug)]
pub struct ExtraCa {
    pub path: String,
    certs: Vec<reqwest::Certificate>,
    /// When the first of the certificates runs out, and its name.
    pub expires: DateTime<Utc>,
    pub expires_name: String,
}

impl ExtraCa {
    pub fn count(&self) -> usize {
        self.certs.len()
    }

    fn parse(path: &str, pem: &[u8]) -> anyhow::Result<ExtraCa> {
        let mut certs = Vec::new();
        let mut first: Option<(DateTime<Utc>, String)> = None;
        for block in x509_parser::pem::Pem::iter_from_buffer(pem) {
            let block = block.context("not valid PEM")?;
            // A private key has no business here: say so instead of skipping it.
            anyhow::ensure!(block.label == "CERTIFICATE", "contains a \"{}\" block; only certificates belong in it", block.label);
            let cert = block.parse_x509().context("a certificate in it can't be read")?;
            let name = cert.subject().to_string();
            let expires = DateTime::from_timestamp(cert.validity().not_after.timestamp(), 0).context("a certificate in it has no usable expiry date")?;
            if first.as_ref().is_none_or(|(t, _)| expires < *t) {
                first = Some((expires, name));
            }
            certs.push(reqwest::Certificate::from_der(&block.contents)?);
        }
        let (expires, expires_name) = first.context("contains no certificate (expected PEM: -----BEGIN CERTIFICATE-----)")?;
        let ca = ExtraCa { path: path.to_string(), certs, expires, expires_name };
        // reqwest only looks at the certificates when it builds a client.
        ca.add_to(reqwest::Client::builder()).build().context("a certificate in it can't be used as a certificate authority")?;
        Ok(ca)
    }

    fn add_to(&self, builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
        self.certs.iter().fold(builder, |b, c| b.add_root_certificate(c.clone()))
    }
}

/// Reads the file, if the setting names one.
pub fn init() -> anyhow::Result<()> {
    let Some(path) = std::env::var(SETTING).ok().filter(|p| !p.trim().is_empty()) else { return Ok(()) };
    let pem = std::fs::read(&path).with_context(|| format!("{SETTING}: can't read {path}"))?;
    let ca = ExtraCa::parse(&path, &pem).with_context(|| format!("{SETTING}: {path}"))?;
    tracing::info!(path = %ca.path, certificates = ca.count(), expires = %ca.expires.date_naive(), "extra certificate authority");
    let _ = LOADED.set(ca);
    Ok(())
}

pub fn loaded() -> Option<&'static ExtraCa> {
    LOADED.get()
}

/// A client builder that also trusts the extra certificates.
pub fn client() -> reqwest::ClientBuilder {
    let builder = reqwest::Client::builder();
    match loaded() {
        Some(ca) => ca.add_to(builder),
        None => builder,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A throwaway CA made for this test (its key is gone).
    const CA: &str = "-----BEGIN CERTIFICATE-----
MIIBajCCARCgAwIBAgIULn+5fR9NuX7TjDIcJfyA+4BdLFgwCgYIKoZIzj0EAwIw
GjEYMBYGA1UEAwwPUG9Qb3N0YSB0ZXN0IENBMCAXDTI2MTIxNzEwMTg1NVoYDzIx
MjYxMTIzMTAxODU1WjAaMRgwFgYDVQQDDA9Qb1Bvc3RhIHRlc3QgQ0EwWTATBgcq
hkjOPQIBBggqhkjOPQMBBwNCAAQhVKJXDeIssqxvQ9y+0JNLHyP7JiUR0ype4w3B
aNqNhrGDPG5s0qmm4s8zc/VocUjX4cOwcnBU41QetVciC5k/ozIwMDAdBgNVHQ4E
FgQUopYtI8cjQGGaESNbCeU7ipstjSwwDwYDVR0TAQH/BAUwAwEB/zAKBggqhkjO
PQQDAgNIADBFAiA25p22GHqJrsAohtZjpXFCs4Kb9YmWaUzuJDlWSmkPsgIhAPP8
p88Mt1LWHNFNIftxJ8MxeUQ0U/fmF/Vc+bemVXhm
-----END CERTIFICATE-----";

    fn error(pem: &str) -> String {
        format!("{:#}", ExtraCa::parse("ca.crt", pem.as_bytes()).unwrap_err())
    }

    #[test]
    fn reads_one_or_more_certificates() {
        let ca = ExtraCa::parse("ca.crt", CA.as_bytes()).unwrap();
        assert_eq!(ca.count(), 1);
        assert_eq!(ca.expires_name, "CN=PoPosta test CA");
        assert_eq!(ca.expires.date_naive().to_string(), "2126-11-23");
        // Text around the blocks is normal in a CA bundle.
        assert_eq!(ExtraCa::parse("ca.crt", format!("# internal CA\n{CA}\n{CA}").as_bytes()).unwrap().count(), 2);
    }

    #[test]
    fn refuses_a_file_it_cant_use() {
        assert!(error("").contains("contains no certificate"));
        assert!(error("not a certificate").contains("contains no certificate"));
        assert!(error(&CA.replace("CERTIFICATE", "PRIVATE KEY")).contains("only certificates belong in it"));
        assert!(!error("-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n").is_empty());
        // A good certificate doesn't hide a broken one.
        assert!(!error(&format!("{CA}\n-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n")).is_empty());
    }
}

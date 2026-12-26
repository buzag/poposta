//! Thin client for Stalwart 1.x.
//!
//! * Mail is reached through ONE service account that is a member of every
//!   group inbox; JMAP gives that session one account id per inbox.
//! * Groups, membership and aliases are managed with the admin credential via
//!   Stalwart's `urn:stalwart:jmap` management objects (`x:Account`, `x:Domain`).
//! * Changes arrive over the JMAP EventSource push endpoint.

use futures::StreamExt;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::{mpsc, RwLock};

pub const CORE: &str = "urn:ietf:params:jmap:core";
pub const MAIL: &str = "urn:ietf:params:jmap:mail";
pub const SUBMISSION: &str = "urn:ietf:params:jmap:submission";
pub const BLOB: &str = "urn:ietf:params:jmap:blob";
pub const STALWART: &str = "urn:stalwart:jmap";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("http: {0}")]
    Http(#[from] reqwest::Error),
    #[error("jmap method error {method}: {kind} {description}")]
    Method { method: String, kind: String, description: String },
    #[error("jmap set failed: {0}")]
    SetFailed(String),
    #[error("unexpected response: {0}")]
    Unexpected(String),
    #[error("not found: {0}")]
    NotFound(String),
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Debug)]
pub struct Credentials {
    pub user: String,
    pub secret: String,
}

#[derive(Clone, Debug)]
pub struct Config {
    /// e.g. http://127.0.0.1:8080
    pub base_url: String,
    pub service: Credentials,
    pub admin: Credentials,
}

#[derive(Clone, Debug)]
pub struct SessionAccount {
    pub id: String,
    pub name: String,
    pub is_personal: bool,
}

#[derive(Clone, Debug)]
pub struct GroupInfo {
    pub id: String,
    pub name: String,
    pub email: String,
    pub aliases: Vec<String>,
    pub description: Option<String>,
    /// Bytes the mailbox takes on disk (Stalwart keeps this count up to date).
    pub used_bytes: i64,
}

#[derive(Clone, Debug)]
pub struct DomainDetails {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub sub_addressing: bool,
    pub dns_zone: String,
    /// Where mail to addresses that don't exist on the domain goes.
    pub catch_all: Option<String>,
}

/// Responses of one JMAP request, in call order.
#[derive(Debug)]
pub struct Responses(pub Vec<(String, Value, String)>);

impl Responses {
    /// Body of the response with the given call id; method errors become `Err`.
    pub fn get(&self, call_id: &str) -> Result<&Value> {
        let (name, body, _) = self
            .0
            .iter()
            .find(|(_, _, id)| id == call_id)
            .ok_or_else(|| Error::Unexpected(format!("missing response {call_id}")))?;
        if name == "error" {
            return Err(Error::Method {
                method: call_id.to_string(),
                kind: body["type"].as_str().unwrap_or("").to_string(),
                description: body["description"].as_str().unwrap_or("").to_string(),
            });
        }
        Ok(body)
    }

    /// Like `get`, but also turns `notCreated` / `notUpdated` / `notDestroyed` into errors.
    pub fn set_ok(&self, call_id: &str) -> Result<&Value> {
        let body = self.get(call_id)?;
        for key in ["notCreated", "notUpdated", "notDestroyed"] {
            if let Some(m) = body.get(key).and_then(Value::as_object) {
                if !m.is_empty() {
                    return Err(Error::SetFailed(format!("{key}: {}", Value::Object(m.clone()))));
                }
            }
        }
        Ok(body)
    }
}

pub struct Stalwart {
    http: reqwest::Client,
    cfg: Config,
    admin_account: RwLock<Option<String>>,
}

impl Stalwart {
    pub fn new(cfg: Config) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .expect("reqwest client");
        Stalwart { http, cfg, admin_account: RwLock::new(None) }
    }

    pub fn service_user(&self) -> &str {
        &self.cfg.service.user
    }

    async fn request(&self, creds: &Credentials, using: &[&str], calls: Vec<Value>) -> Result<Responses> {
        let body = json!({ "using": using, "methodCalls": calls });
        let resp = self
            .http
            .post(format!("{}/jmap/", self.cfg.base_url))
            .basic_auth(&creds.user, Some(&creds.secret))
            .json(&body)
            .send()
            .await?;
        let status = resp.status();
        let v: Value = resp.json().await?;
        if !status.is_success() {
            return Err(Error::Unexpected(format!("HTTP {status}: {v}")));
        }
        let mut out = Vec::new();
        for r in v["methodResponses"].as_array().cloned().unwrap_or_default() {
            let a = r.as_array().cloned().unwrap_or_default();
            if a.len() == 3 {
                out.push((
                    a[0].as_str().unwrap_or("").to_string(),
                    a[1].clone(),
                    a[2].as_str().unwrap_or("").to_string(),
                ));
            }
        }
        Ok(Responses(out))
    }

    /// JMAP request as the service account (mail + submission).
    pub async fn jmap(&self, calls: Vec<Value>) -> Result<Responses> {
        self.request(&self.cfg.service, &[CORE, MAIL, SUBMISSION], calls).await
    }

    /// Management request as the admin.
    pub async fn admin(&self, calls: Vec<Value>) -> Result<Responses> {
        self.request(&self.cfg.admin, &[CORE, STALWART, MAIL], calls).await
    }

    async fn session_for(&self, creds: &Credentials) -> Result<Value> {
        Ok(self
            .http
            .get(format!("{}/jmap/session", self.cfg.base_url))
            .basic_auth(&creds.user, Some(&creds.secret))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?)
    }

    /// Accounts reachable by the service account (its own + one per group inbox).
    pub async fn service_accounts(&self) -> Result<Vec<SessionAccount>> {
        let s = self.session_for(&self.cfg.service).await?;
        let mut out = Vec::new();
        if let Some(m) = s["accounts"].as_object() {
            for (id, a) in m {
                out.push(SessionAccount {
                    id: id.clone(),
                    name: a["name"].as_str().unwrap_or("").to_string(),
                    is_personal: a["isPersonal"].as_bool().unwrap_or(false),
                });
            }
        }
        Ok(out)
    }

    pub async fn admin_account_id(&self) -> Result<String> {
        if let Some(id) = self.admin_account.read().await.clone() {
            return Ok(id);
        }
        let s = self.session_for(&self.cfg.admin).await?;
        let id = s["primaryAccounts"][MAIL]
            .as_str()
            .ok_or_else(|| Error::Unexpected("admin session without primary account".into()))?
            .to_string();
        *self.admin_account.write().await = Some(id.clone());
        Ok(id)
    }

    // ---------------------------------------------------------------------
    // Management
    // ---------------------------------------------------------------------

    pub async fn domains(&self) -> Result<Vec<(String, String)>> {
        let aid = self.admin_account_id().await?;
        let r = self
            .admin(vec![
                json!(["x:Domain/query", {"accountId": aid}, "0"]),
                json!(["x:Domain/get", {"accountId": aid, "#ids": {"resultOf": "0", "name": "x:Domain/query", "path": "/ids"}, "properties": ["name"]}, "1"]),
            ])
            .await?;
        Ok(list(r.get("1")?)
            .iter()
            .map(|d| (s(&d["id"]), s(&d["name"])))
            .collect())
    }

    pub async fn domain_id(&self, name: &str) -> Result<String> {
        self.domains()
            .await?
            .into_iter()
            .find(|(_, n)| n.eq_ignore_ascii_case(name))
            .map(|(id, _)| id)
            .ok_or_else(|| Error::NotFound(format!("domain {name}")))
    }

    async fn accounts(&self, kind: &str) -> Result<Vec<Value>> {
        let aid = self.admin_account_id().await?;
        let r = self
            .admin(vec![
                json!(["x:Account/query", {"accountId": aid}, "0"]),
                json!(["x:Account/get", {"accountId": aid, "#ids": {"resultOf": "0", "name": "x:Account/query", "path": "/ids"}}, "1"]),
            ])
            .await?;
        Ok(list(r.get("1")?)
            .into_iter()
            .filter(|a| a["@type"].as_str() == Some(kind))
            .collect())
    }

    pub async fn groups(&self) -> Result<Vec<GroupInfo>> {
        let domains: HashMap<String, String> = self.domains().await?.into_iter().collect();
        Ok(self
            .accounts("Group")
            .await?
            .into_iter()
            .map(|g| {
                let aliases = g["aliases"]
                    .as_object()
                    .map(|m| {
                        m.values()
                            .filter_map(|a| {
                                let d = domains.get(a["domainId"].as_str()?)?;
                                Some(format!("{}@{}", a["name"].as_str()?, d))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                GroupInfo {
                    id: s(&g["id"]),
                    name: s(&g["name"]),
                    email: s(&g["emailAddress"]),
                    aliases,
                    description: g["description"].as_str().map(str::to_string),
                    used_bytes: g["usedDiskQuota"].as_i64().unwrap_or(0),
                }
            })
            .collect())
    }

    async fn service_principal(&self) -> Result<Value> {
        let user = self.cfg.service.user.to_lowercase();
        self.accounts("User")
            .await?
            .into_iter()
            .find(|a| a["emailAddress"].as_str().map(str::to_lowercase) == Some(user.clone()))
            .ok_or_else(|| Error::NotFound("service account principal".into()))
    }

    /// Creates the group principal for an inbox and returns its principal id.
    pub async fn create_group(&self, local_part: &str, domain: &str, description: &str) -> Result<String> {
        let aid = self.admin_account_id().await?;
        let domain_id = self.domain_id(domain).await?;
        let r = self
            .admin(vec![json!(["x:Account/set", {"accountId": aid, "create": {"g": {
                "@type": "Group", "name": local_part, "domainId": domain_id, "description": description,
                "roles": {"@type": "Default"}, "permissions": {"@type": "Inherit"}
            }}}, "0"])])
            .await?;
        let body = r.set_ok("0")?;
        Ok(s(&body["created"]["g"]["id"]))
    }

    pub async fn delete_group(&self, group_id: &str) -> Result<()> {
        let aid = self.admin_account_id().await?;
        // A group cannot be destroyed while accounts are linked to it as members.
        let svc = self.service_principal().await?;
        if svc["memberGroupIds"].get(group_id).is_some() {
            let r = self
                .admin(vec![json!(["x:Account/set", {"accountId": aid, "update": {
                    s(&svc["id"]): {format!("memberGroupIds/{group_id}"): null}
                }}, "0"])])
                .await?;
            r.set_ok("0")?;
        }
        let r = self
            .admin(vec![json!(["x:Account/set", {"accountId": aid, "destroy": [group_id]}, "0"])])
            .await?;
        r.set_ok("0")?;
        Ok(())
    }

    /// Creates the service account (a plain user in the domain of its address)
    /// unless it exists. Returns whether it was created.
    pub async fn ensure_service_account(&self) -> Result<bool> {
        match self.service_principal().await {
            Ok(_) => return Ok(false),
            Err(Error::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
        let (local, domain) = self
            .cfg
            .service
            .user
            .split_once('@')
            .ok_or_else(|| Error::Unexpected(format!("service user {} is not an email address", self.cfg.service.user)))?;
        let aid = self.admin_account_id().await?;
        let domain_id = self.domain_id(domain).await?;
        let r = self
            .admin(vec![json!(["x:Account/set", {"accountId": aid, "create": {"svc": {
                "@type": "User", "name": local, "domainId": domain_id,
                "description": "PoPosta backend service account",
                "credentials": {"0": {"@type": "Password", "secret": self.cfg.service.secret}},
                "roles": {"@type": "User"}, "permissions": {"@type": "Inherit"}
            }}}, "0"])])
            .await?;
        r.set_ok("0")?;
        Ok(true)
    }

    /// The service account's `permissions` value, as Stalwart stores it.
    pub async fn service_permissions(&self) -> Result<Value> {
        Ok(self.service_principal().await?["permissions"].clone())
    }

    /// Replaces the service account's `permissions` value.
    pub async fn set_service_permissions(&self, permissions: Value) -> Result<()> {
        let id = s(&self.service_principal().await?["id"]);
        let aid = self.admin_account_id().await?;
        let r = self
            .admin(vec![json!(["x:Account/set", {"accountId": aid, "update": {id: {"permissions": permissions}}}, "0"])])
            .await?;
        r.set_ok("0")?;
        Ok(())
    }

    /// Permissions that lift the upload quota (50 MB or 1000 files an hour
    /// by default) and the request rate limit, for a bulk import.
    pub fn unlimited_permissions() -> Value {
        json!({"@type": "Merge", "enabledPermissions": {"unlimitedUploads": true, "unlimitedRequests": true}, "disabledPermissions": {}})
    }

    /// Moves every Stalwart listener bound to `port` to `to` (PoPosta serves
    /// HTTPS on 443 itself). Returns the names of the moved listeners;
    /// Stalwart binds the new port only after a restart.
    pub async fn move_listeners(&self, port: u16, to: u16) -> Result<Vec<String>> {
        let aid = self.admin_account_id().await?;
        let r = self
            .admin(vec![json!(["x:NetworkListener/get", {"accountId": aid, "properties": ["id", "name", "bind"]}, "0"])])
            .await?;
        let mut update = Map::new();
        let mut moved = Vec::new();
        for l in list(r.get("0")?) {
            let Some(bind) = l["bind"].as_object() else { continue };
            let suffix = format!(":{port}");
            if !bind.keys().any(|a| a.ends_with(&suffix)) {
                continue;
            }
            let new_bind: Map<String, Value> = bind
                .iter()
                .map(|(a, v)| match a.strip_suffix(&suffix) {
                    Some(host) => (format!("{host}:{to}"), v.clone()),
                    None => (a.clone(), v.clone()),
                })
                .collect();
            update.insert(s(&l["id"]), json!({"bind": new_bind}));
            moved.push(s(&l["name"]));
        }
        if !update.is_empty() {
            let r = self
                .admin(vec![json!(["x:NetworkListener/set", {"accountId": aid, "update": update}, "0"])])
                .await?;
            r.set_ok("0")?;
        }
        Ok(moved)
    }

    /// The mail server's own name (SMTP greeting, MX target), lowercase.
    pub async fn hostname(&self) -> Result<String> {
        let aid = self.admin_account_id().await?;
        let r = self
            .admin(vec![json!(["x:SystemSettings/get", {"accountId": aid, "ids": ["singleton"], "properties": ["defaultHostname"]}, "0"])])
            .await?;
        let settings = list(r.get("0")?).into_iter().next().unwrap_or_default();
        let hostname = s(&settings["defaultHostname"]).to_lowercase();
        if hostname.is_empty() {
            return Err(Error::Unexpected("Stalwart returned no system settings (default hostname unknown)".into()));
        }
        Ok(hostname)
    }

    /// Makes a certificate (PEM chain and key, e.g. PoPosta's Let's Encrypt
    /// one) Stalwart's default certificate, which SMTP STARTTLS presents,
    /// if it covers Stalwart's hostname. Returns whether anything changed.
    pub async fn set_default_certificate(&self, names: &[String], chain_pem: &str, key_pem: &str) -> Result<bool> {
        let aid = self.admin_account_id().await?;
        let r = self
            .admin(vec![json!(["x:SystemSettings/get", {"accountId": aid, "ids": ["singleton"], "properties": ["defaultCertificateId", "defaultHostname"]}, "0"])])
            .await?;
        let settings = list(r.get("0")?).into_iter().next().unwrap_or_default();
        let hostname = s(&settings["defaultHostname"]).to_lowercase();
        if hostname.is_empty() {
            // Stalwart 1.2.4 returns nothing for a singleton get without
            // ids: report it instead of silently skipping the certificate.
            return Err(Error::Unexpected("Stalwart returned no system settings (default hostname unknown)".into()));
        }
        if !names.iter().any(|n| n.eq_ignore_ascii_case(&hostname)) {
            return Ok(false);
        }
        let cert = json!({
            "certificate": {"@type": "Text", "value": chain_pem},
            "privateKey": {"@type": "Text", "secret": key_pem},
        });
        let current = s(&settings["defaultCertificateId"]);
        if current.is_empty() {
            let r = self
                .admin(vec![
                    json!(["x:Certificate/set", {"accountId": aid, "create": {"c": cert}}, "0"]),
                    json!(["x:SystemSettings/set", {"accountId": aid, "update": {"singleton": {"defaultCertificateId": "#c"}}}, "1"]),
                ])
                .await?;
            r.set_ok("0")?;
            r.set_ok("1")?;
            return Ok(true);
        }
        let r = self
            .admin(vec![json!(["x:Certificate/get", {"accountId": aid, "ids": [current.clone()], "properties": ["certificate"]}, "0"])])
            .await?;
        let have = list(r.get("0")?).first().map(|c| s(&c["certificate"]["value"])).unwrap_or_default();
        if have.trim() == chain_pem.trim() {
            return Ok(false);
        }
        let mut update = Map::new();
        update.insert(current, cert);
        let r = self
            .admin(vec![json!(["x:Certificate/set", {"accountId": aid, "update": update}, "0"])])
            .await?;
        r.set_ok("0")?;
        Ok(true)
    }

    /// Switches off Stalwart's automatic deletion of Trash and Junk mail
    /// (30 days by default): PoPosta empties them itself, honouring its
    /// retention rule. Returns whether anything changed.
    pub async fn disable_trash_expiry(&self) -> Result<bool> {
        let aid = self.admin_account_id().await?;
        let r = self
            .admin(vec![json!(["x:DataRetention/get", {"accountId": aid, "ids": ["singleton"], "properties": ["expungeTrashAfter"]}, "0"])])
            .await?;
        let cur = list(r.get("0")?).into_iter().next().unwrap_or_default();
        if cur["expungeTrashAfter"].is_null() {
            return Ok(false);
        }
        let r = self
            .admin(vec![json!(["x:DataRetention/set", {"accountId": aid, "update": {"singleton": {"expungeTrashAfter": null}}}, "0"])])
            .await?;
        r.set_ok("0")?;
        Ok(true)
    }

    /// Makes Stalwart load changed certificates without a restart.
    pub async fn reload_tls_certificates(&self) -> Result<()> {
        let aid = self.admin_account_id().await?;
        let r = self
            .admin(vec![json!(["x:Action/set", {"accountId": aid, "create": {"r": {"@type": "ReloadTlsCertificates"}}}, "0"])])
            .await?;
        r.set_ok("0")?;
        Ok(())
    }

    /// Stalwart's MTA-STS policy (`/.well-known/mta-sts.txt`), built from its
    /// MTA-STS settings and hostname.
    pub async fn mta_sts_policy(&self, host: &str) -> Result<String> {
        let res = self
            .http
            .get(format!("{}/.well-known/mta-sts.txt", self.cfg.base_url))
            .header(reqwest::header::HOST, host)
            .send()
            .await?
            .error_for_status()?;
        Ok(res.text().await?)
    }

    /// Ensures the service account is a member of every given group.
    pub async fn ensure_service_member(&self, group_ids: &[String]) -> Result<bool> {
        let aid = self.admin_account_id().await?;
        let p = self.service_principal().await?;
        let mut current: Map<String, Value> = p["memberGroupIds"].as_object().cloned().unwrap_or_default();
        let mut changed = false;
        for g in group_ids {
            if !current.contains_key(g) {
                current.insert(g.clone(), Value::Bool(true));
                changed = true;
            }
        }
        if changed {
            let r = self
                .admin(vec![json!(["x:Account/set", {"accountId": aid, "update": {
                    s(&p["id"]): {"memberGroupIds": Value::Object(current)}
                }}, "0"])])
                .await?;
            r.set_ok("0")?;
        }
        Ok(changed)
    }

    pub async fn set_group_aliases(&self, group_id: &str, aliases: &[String]) -> Result<()> {
        let aid = self.admin_account_id().await?;
        let domains = self.domains().await?;
        let mut m = Map::new();
        for (i, a) in aliases.iter().enumerate() {
            let (local, dom) = a.split_once('@').ok_or_else(|| Error::Unexpected(format!("bad alias {a}")))?;
            let did = domains
                .iter()
                .find(|(_, n)| n.eq_ignore_ascii_case(dom))
                .map(|(id, _)| id.clone())
                .ok_or_else(|| Error::NotFound(format!("domain {dom}")))?;
            m.insert(i.to_string(), json!({"name": local, "domainId": did, "enable": true}));
        }
        let r = self
            .admin(vec![json!(["x:Account/set", {"accountId": aid, "update": {group_id: {"aliases": Value::Object(m)}}}, "0"])])
            .await?;
        r.set_ok("0")?;
        Ok(())
    }

    /// Domains with the DNS records Stalwart wants published for each.
    pub async fn domain_details(&self) -> Result<Vec<DomainDetails>> {
        let aid = self.admin_account_id().await?;
        let r = self
            .admin(vec![
                json!(["x:Domain/query", {"accountId": aid}, "0"]),
                json!(["x:Domain/get", {"accountId": aid, "#ids": {"resultOf": "0", "name": "x:Domain/query", "path": "/ids"},
                    "properties": ["name", "enable", "dnsZoneFile", "subAddressing", "catchAllAddress"]}, "1"]),
            ])
            .await?;
        Ok(list(r.get("1")?)
            .iter()
            .map(|d| DomainDetails {
                id: s(&d["id"]),
                name: s(&d["name"]),
                enabled: d["enable"].as_bool().unwrap_or(true),
                sub_addressing: d["subAddressing"]["@type"].as_str() != Some("Disabled"),
                dns_zone: s(&d["dnsZoneFile"]),
                catch_all: d["catchAllAddress"].as_str().filter(|a| !a.is_empty()).map(str::to_string),
            })
            .collect())
    }

    /// Sends mail for addresses that don't exist on the domain to `address`
    /// (`None`: they bounce, as by default).
    pub async fn set_catch_all(&self, domain_id: &str, address: Option<&str>) -> Result<()> {
        let aid = self.admin_account_id().await?;
        let r = self
            .admin(vec![json!(["x:Domain/set", {"accountId": aid, "update": {domain_id: {"catchAllAddress": address}}}, "0"])])
            .await?;
        r.set_ok("0")?;
        Ok(())
    }

    /// Creates a mail domain with sub-addressing on; Stalwart generates DKIM keys.
    pub async fn create_domain(&self, name: &str) -> Result<String> {
        let aid = self.admin_account_id().await?;
        let r = self
            .admin(vec![json!(["x:Domain/set", {"accountId": aid, "create": {"d": {
                "name": name, "subAddressing": {"@type": "Enabled"}
            }}}, "0"])])
            .await?;
        Ok(s(&r.set_ok("0")?["created"]["d"]["id"]))
    }

    /// Deletes a domain, first removing the DKIM keys linked to it.
    pub async fn delete_domain(&self, domain_id: &str) -> Result<()> {
        let aid = self.admin_account_id().await?;
        for _ in 0..5 {
            let r = self
                .admin(vec![json!(["x:Domain/set", {"accountId": aid, "destroy": [domain_id]}, "0"])])
                .await?;
            let body = r.get("0")?;
            let Some(err) = body["notDestroyed"].get(domain_id) else { return Ok(()) };
            let dkim: Vec<String> = err["linkedObjects"]
                .as_array()
                .map(|a| a.iter().filter(|l| l["object"] == "DkimSignature").map(|l| s(&l["id"])).collect())
                .unwrap_or_default();
            if dkim.is_empty() {
                return Err(Error::SetFailed(err.to_string()));
            }
            let r = self
                .admin(vec![json!(["x:DkimSignature/set", {"accountId": aid, "destroy": dkim}, "0"])])
                .await?;
            r.set_ok("0")?;
        }
        Err(Error::SetFailed("domain still linked".into()))
    }

    // ---------------------------------------------------------------------
    // Blobs and push
    // ---------------------------------------------------------------------

    /// Uploads a blob (e.g. an attachment) into an inbox's account.
    pub async fn upload(&self, account_id: &str, mime: &str, bytes: Vec<u8>) -> Result<(String, i64)> {
        let v: Value = self
            .http
            .post(format!("{}/jmap/upload/{}/", self.cfg.base_url, urlencode(account_id)))
            .basic_auth(&self.cfg.service.user, Some(&self.cfg.service.secret))
            .header("content-type", mime)
            .body(bytes)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok((s(&v["blobId"]), v["size"].as_i64().unwrap_or(0)))
    }

    /// True when every blob in `blob_ids` belongs to `account_id`: uploaded
    /// there, or part of one of its messages (Blob/lookup, RFC 9404).
    ///
    /// The service account can read every mailbox, and Stalwart serves a
    /// blob to whoever may read it, whatever account the request names. So
    /// before a blob id from a client is downloaded or attached for one
    /// mailbox, ask whether it is that mailbox's.
    pub async fn owns_blobs(&self, account_id: &str, blob_ids: &[&str]) -> Result<bool> {
        if blob_ids.is_empty() {
            return Ok(true);
        }
        let r = self
            .request(
                &self.cfg.service,
                &[CORE, MAIL, BLOB],
                vec![json!(["Blob/lookup", {"accountId": account_id, "typeNames": ["Email"], "ids": blob_ids}, "0"])],
            )
            .await?;
        let found: Vec<&str> = r.get("0")?["list"].as_array().map(|l| l.iter().filter_map(|b| b["id"].as_str()).collect()).unwrap_or_default();
        Ok(blob_ids.iter().all(|id| found.contains(id)))
    }

    pub async fn download(&self, account_id: &str, blob_id: &str, name: &str, mime: &str) -> Result<reqwest::Response> {
        let url = format!(
            "{}/jmap/download/{}/{}/{}?accept={}",
            self.cfg.base_url,
            urlencode(account_id),
            urlencode(blob_id),
            urlencode(name),
            urlencode(mime)
        );
        Ok(self
            .http
            .get(url)
            .basic_auth(&self.cfg.service.user, Some(&self.cfg.service.secret))
            .send()
            .await?
            .error_for_status()?)
    }

    /// Streams JMAP StateChange events (account id -> changed types) forever,
    /// reconnecting with backoff.
    pub async fn watch(&self, tx: mpsc::Sender<HashMap<String, Vec<String>>>) {
        let mut backoff = 1u64;
        loop {
            match self.watch_once(&tx).await {
                Ok(()) => backoff = 1,
                Err(e) => {
                    tracing::warn!(error = %e, "stalwart event stream dropped");
                    backoff = (backoff * 2).min(30);
                }
            }
            if tx.is_closed() {
                return;
            }
            tokio::time::sleep(Duration::from_secs(backoff)).await;
        }
    }

    async fn watch_once(&self, tx: &mpsc::Sender<HashMap<String, Vec<String>>>) -> Result<()> {
        let url = format!(
            "{}/jmap/eventsource/?types=Email,Mailbox,Thread,EmailDelivery&closeafter=no&ping=30",
            self.cfg.base_url
        );
        let http = reqwest::Client::builder().build()?;
        let resp = http
            .get(url)
            .basic_auth(&self.cfg.service.user, Some(&self.cfg.service.secret))
            .header("accept", "text/event-stream")
            .send()
            .await?
            .error_for_status()?;
        tracing::info!("stalwart event stream connected");
        let mut stream = resp.bytes_stream();
        let mut buf = String::new();
        while let Some(chunk) = stream.next().await {
            buf.push_str(&String::from_utf8_lossy(&chunk?));
            while let Some(pos) = buf.find("\n\n") {
                let event: String = buf.drain(..pos + 2).collect();
                let mut data = String::new();
                for line in event.lines() {
                    if let Some(d) = line.strip_prefix("data:") {
                        data.push_str(d.trim_start());
                    }
                }
                if data.is_empty() {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(&data) else { continue };
                if v["@type"] != "StateChange" {
                    continue;
                }
                let mut changed = HashMap::new();
                if let Some(m) = v["changed"].as_object() {
                    for (acct, types) in m {
                        let t = types.as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
                        changed.insert(acct.clone(), t);
                    }
                }
                if tx.send(changed).await.is_err() {
                    return Ok(());
                }
            }
        }
        Ok(())
    }
}

/// What Stalwart's first-start setup (bootstrap mode) is told.
#[derive(Clone, Debug)]
pub struct BootstrapSettings {
    /// Public mail hostname, e.g. mail.example.com.
    pub hostname: String,
    /// First mail domain, e.g. example.com.
    pub domain: String,
    /// Ask Let's Encrypt for a certificate for `hostname`.
    pub request_tls_certificate: bool,
    /// Where Stalwart keeps mail, accounts and settings.
    pub data_store: DataStore,
}

/// Stalwart's data store, chosen once at bootstrap.
#[derive(Clone, Debug)]
pub enum DataStore {
    /// Stalwart's default.
    Default,
    /// A RocksDB directory.
    RocksDb(String),
    /// A Postgres database: PoPosta's backups then include the mail.
    Postgres(PostgresStore),
}

#[derive(Clone)]
pub struct PostgresStore {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    pub password: String,
}

impl std::fmt::Debug for PostgresStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "postgres://{}@{}:{}/{}", self.user, self.host, self.port, self.database)
    }
}

/// Completes Stalwart's bootstrap mode (no config file yet) through the
/// `x:Bootstrap` singleton, using the recovery admin. Stalwart writes its
/// config file and must then be restarted. Returns the permanent admin
/// account that Stalwart created.
pub async fn bootstrap(base_url: &str, recovery: &Credentials, b: &BootstrapSettings) -> Result<Credentials> {
    let http = reqwest::Client::builder().timeout(Duration::from_secs(60)).build()?;
    let session: Value = http
        .get(format!("{base_url}/jmap/session"))
        .basic_auth(&recovery.user, Some(&recovery.secret))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let aid = session["primaryAccounts"][STALWART]
        .as_str()
        .ok_or_else(|| Error::Unexpected("bootstrap session without a management account".into()))?;
    let mut update = json!({
        "defaultHostname": b.hostname,
        "defaultDomain": b.domain,
        "requestTlsCertificate": b.request_tls_certificate,
        "generateDkimKeys": true,
        "tracer": {"@type": "Stdout", "level": "info", "ansi": false, "enable": true},
    });
    match &b.data_store {
        DataStore::Default => {}
        DataStore::RocksDb(path) => {
            update["dataStore"] = json!({
                "@type": "RocksDb", "path": path, "blobSize": 4096, "bufferSize": 134217728,
                "poolWorkers": null, "cacheSize": null
            });
        }
        DataStore::Postgres(pg) => {
            update["dataStore"] = json!({
                "@type": "PostgreSql", "host": pg.host, "port": pg.port, "database": pg.database,
                "authUsername": pg.user, "authSecret": {"@type": "Value", "secret": pg.password},
                "useTls": false, "allowInvalidCerts": false, "tlsSettings": {"@type": "Default"},
                "connectTimeout": 15000, "responseTimeout": 120000, "poolMaxConnections": null,
                "poolRecyclingMethod": "fast", "readReplicas": {}, "options": null
            });
        }
    }
    let body = json!({
        "using": [CORE, STALWART],
        "methodCalls": [["x:Bootstrap/set", {"accountId": aid, "update": {"singleton": update}}, "0"]],
    });
    let v: Value = http
        .post(format!("{base_url}/jmap/"))
        .basic_auth(&recovery.user, Some(&recovery.secret))
        .json(&body)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let r = &v["methodResponses"][0];
    if r[0] != "x:Bootstrap/set" {
        return Err(Error::Unexpected(format!("bootstrap: {r}")));
    }
    if let Some(e) = r[1]["notUpdated"]["singleton"].as_object() {
        return Err(Error::SetFailed(format!("bootstrap: {}", Value::Object(e.clone()))));
    }
    let done = &r[1]["updated"]["singleton"];
    match (done["username"].as_str(), done["secret"].as_str()) {
        (Some(user), Some(secret)) => Ok(Credentials { user: user.to_string(), secret: secret.to_string() }),
        _ => Err(Error::Unexpected("bootstrap returned no administrator account".into())),
    }
}

pub fn s(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}

pub fn list(v: &Value) -> Vec<Value> {
    v["list"].as_array().cloned().unwrap_or_default()
}

pub fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

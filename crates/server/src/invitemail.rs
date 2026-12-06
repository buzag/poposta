//! The invitation email to someone who has never signed in: which mailboxes
//! they got, where PoPosta is, and what sign-in account they need. PoPosta
//! has no passwords of its own, so the email explains the requirements of the
//! sign-in provider (an account with exactly this email, marked verified).
//!
//! It is sent from the shared mailbox they were invited to (it shows up in
//! its Sent folder), with replies going to the person who invited them.

use crate::access::{self, InboxRow};
use crate::auth::CurrentUser;
use crate::error::ApiResult;
use crate::AppState;
use poposta_api_types::Role;
use poposta_stalwart::s as s_;
use serde_json::json;

/// What the role lets them do, for the email.
fn role_text(r: Role) -> &'static str {
    match r {
        Role::Viewer => "read its mail",
        Role::Drafter => "read its mail and write drafts for others to send",
        Role::User => "read, answer and organize its mail",
        Role::Manager => "read, answer and organize its mail, and decide who has access",
    }
}

fn mailbox_line(i: &InboxRow) -> String {
    if i.display_name.is_empty() || i.display_name.eq_ignore_ascii_case(&i.address) {
        i.address.clone()
    } else {
        format!("{} ({})", i.address, i.display_name)
    }
}

/// "auth.example.com" from the issuer URL; empty in setup mode.
fn provider_host(issuer: &str) -> String {
    url::Url::parse(issuer).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default()
}

pub struct Mail {
    pub subject: String,
    pub text: String,
}

/// The email for `to`, invited by `by` to `mailboxes`.
pub fn compose(public_url: &str, issuer: &str, by: &CurrentUser, to: &str, mailboxes: &[(InboxRow, Role)]) -> Mail {
    let inviter = if by.name.trim().is_empty() { by.email.clone() } else { by.name.clone() };
    // Bots and the setup admin (no real address) can't be asked for help.
    let reachable = !by.is_bot && by.email.contains('@');
    let inviter_full = if !reachable || inviter == by.email { inviter.clone() } else { format!("{inviter} ({})", by.email) };
    let ask = if reachable { inviter_full.clone() } else { "your PoPosta admin".to_string() };
    let (subject, access) = match mailboxes {
        [(i, r)] => (
            format!("{inviter} invited you to {} on PoPosta", i.address),
            format!(
                "{inviter_full} gave you access to the shared mailbox\n{} in PoPosta, as {}: you can {}.",
                mailbox_line(i),
                r.label(),
                role_text(*r)
            ),
        ),
        list => (
            format!("{inviter} invited you to {} shared mailboxes on PoPosta", list.len()),
            format!(
                "{inviter_full} gave you access to these shared mailboxes in PoPosta:\n\n{}",
                list.iter().map(|(i, r)| format!("  - {}, as {}: you can {}", mailbox_line(i), r.label(), role_text(*r))).collect::<Vec<_>>().join("\n")
            ),
        ),
    };
    let host = provider_host(issuer);
    let service = if host.is_empty() { "your organization's sign-in service".to_string() } else { format!("your organization's sign-in service ({host})") };
    let url = public_url.trim_end_matches('/');
    let text = format!(
        "Hello,\n\n{access}\n\nOpen PoPosta here:\n\n    {url}\n\n\
         HOW TO SIGN IN\n\n\
         PoPosta has no passwords of its own. You sign in with {service},\n\
         with an account that:\n\n\
         \x20 - uses exactly this email address: {to}\n\
         \x20 - has that email address marked as verified\n\n\
         If you don't have such an account yet, or signing in doesn't work,\n\
         ask {ask} to set it up. Your access is waiting for you for 30 days.\n\n\
         -- \nSent by PoPosta on behalf of {inviter}\n"
    );
    Mail { subject, text }
}

/// Sends the invitation from `from`'s address.
pub async fn send(s: &AppState, by: &CurrentUser, from: &InboxRow, to: &str, mailboxes: &[(InboxRow, Role)]) -> ApiResult<()> {
    let mail = compose(&s.cfg.public_url, &s.oidc.settings().issuer, by, to, mailboxes);
    let account = from.account()?.to_string();
    let boxes = access::boxes(&s.db, from.id).await?;
    let identity = crate::send::identity_for(s, &account, from, &from.address).await?;
    let mut email = json!({
        "mailboxIds": {boxes.sent.clone(): true},
        "keywords": {"$seen": true},
        "from": [{"name": access::from_name(&s.db, from, &from.address).await?, "email": from.address}],
        "to": [{"email": to}],
        "subject": mail.subject,
        "bodyValues": {"t": {"value": mail.text}},
        "textBody": [{"partId": "t", "type": "text/plain"}],
    });
    if !by.is_bot && by.email.contains('@') {
        email["replyTo"] = json!([{"name": by.name, "email": by.email}]);
    }
    let r = s
        .st
        .jmap(vec![
            json!(["Email/set", {"accountId": account, "create": {"m": email}}, "0"]),
            json!(["EmailSubmission/set", {"accountId": account, "create": {"s": {"identityId": identity, "emailId": "#m"}}}, "1"]),
        ])
        .await?;
    let created = r.set_ok("0")?;
    let email_id = s_(&created["created"]["m"]["id"]);
    r.set_ok("1")?;
    crate::admin::audit(&s.db, Some(by.id), Some(from.id), "invite.email_sent", None, Some(to), if by.is_bot { "api" } else { "web" }).await?;
    tracing::info!(%to, from = %from.address, email = %email_id, "invitation email sent");
    if let Err(e) = crate::mailindex::sync_inbox(s, from).await {
        tracing::warn!(error = %e, "sync after invitation email failed");
    }
    Ok(())
}

/// Sends it, logging instead of failing: the invite itself is already saved.
/// Returns a note for the person who invited, if it couldn't be sent.
pub async fn try_send(s: &AppState, by: &CurrentUser, from: &InboxRow, to: &str, mailboxes: &[(InboxRow, Role)]) -> Option<String> {
    match send(s, by, from, to, mailboxes).await {
        Ok(()) => None,
        Err(e) => {
            tracing::warn!(%to, error = %e, "invitation email failed");
            let _ = crate::admin::audit(&s.db, Some(by.id), Some(from.id), "invite.email_failed", None, Some(&format!("{to}: {e}")), "web").await;
            Some(format!("the invitation email to {to} could not be sent ({e})"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn inbox(address: &str, name: &str) -> InboxRow {
        InboxRow {
            id: Uuid::nil(),
            slug: "s".into(),
            address: address.into(),
            display_name: name.into(),
            domain: "example.com".into(),
            stalwart_principal_id: String::new(),
            stalwart_account_id: None,
            autolabel_mode: "existing".into(),
            label_cap: 0,
            icon: None,
        }
    }

    fn person() -> CurrentUser {
        CurrentUser { id: Uuid::nil(), email: "anna@example.com".into(), name: "Anna Kovács".into(), is_admin: true, session_id: String::new(), is_bot: false, scopes: Vec::new() }
    }

    #[test]
    fn one_mailbox() {
        let m = compose("https://mail.example.com/", "https://auth.example.com", &person(), "bob@example.com", &[(inbox("support@example.com", "Support"), Role::User)]);
        assert_eq!(m.subject, "Anna Kovács invited you to support@example.com on PoPosta");
        assert!(m.text.contains("Anna Kovács (anna@example.com) gave you access to the shared mailbox\nsupport@example.com (Support) in PoPosta, as User"));
        assert!(m.text.contains("    https://mail.example.com\n"));
        assert!(m.text.contains("sign-in service (auth.example.com)"));
        assert!(m.text.contains("uses exactly this email address: bob@example.com"));
        assert!(m.text.contains("ask Anna Kovács (anna@example.com) to set it up"));
    }

    #[test]
    fn several_mailboxes_from_a_bot_in_setup_mode() {
        let mut bot = person();
        bot.is_bot = true;
        bot.name = "Claude".into();
        let m = compose(
            "https://mail.example.com",
            "",
            &bot,
            "bob@example.com",
            &[(inbox("support@example.com", "support@example.com"), Role::Viewer), (inbox("billing@example.com", "Billing"), Role::Manager)],
        );
        assert_eq!(m.subject, "Claude invited you to 2 shared mailboxes on PoPosta");
        assert!(m.text.contains("  - support@example.com, as Viewer: you can read its mail\n"));
        assert!(m.text.contains("  - billing@example.com (Billing), as Manager"));
        assert!(m.text.contains("with your organization's sign-in service,\n"));
        assert!(m.text.contains("ask your PoPosta admin to set it up"));
    }

    #[test]
    fn from_the_setup_admin() {
        let mut setup = person();
        setup.name = "Setup admin".into();
        setup.email = "setup".into();
        let m = compose("https://mail.example.com", "https://auth.example.com", &setup, "bob@example.com", &[(inbox("support@example.com", "Support"), Role::User)]);
        assert!(m.text.contains("Setup admin gave you access"));
        assert!(m.text.contains("ask your PoPosta admin to set it up"));
        assert!(!m.text.contains("(setup)"));
    }
}

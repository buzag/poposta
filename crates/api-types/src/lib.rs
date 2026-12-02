//! Request and response types shared by the PoPosta backend, the web client and
//! (later) the mobile core. Timestamps are Unix milliseconds; ids are strings.

use serde::{Deserialize, Serialize};

pub type Millis = i64;

// ---------------------------------------------------------------------------
// Roles and identity
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Viewer,
    /// Writes and edits shared drafts; cannot send or change anything else.
    Drafter,
    /// Formerly "agent".
    #[serde(alias = "agent")]
    User,
    Manager,
}

impl Role {
    pub const ALL: [Role; 4] = [Role::Viewer, Role::Drafter, Role::User, Role::Manager];
    /// Roles a bot may hold: managing people stays with people.
    pub const BOT: [Role; 3] = [Role::Viewer, Role::Drafter, Role::User];

    pub fn as_str(self) -> &'static str {
        match self {
            Role::Viewer => "viewer",
            Role::Drafter => "drafter",
            Role::User => "user",
            Role::Manager => "manager",
        }
    }
    pub fn parse(s: &str) -> Option<Role> {
        match s {
            "viewer" => Some(Role::Viewer),
            "drafter" => Some(Role::Drafter),
            "user" | "agent" => Some(Role::User),
            "manager" => Some(Role::Manager),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Role::Viewer => "Viewer",
            Role::Drafter => "Drafter",
            Role::User => "User",
            Role::Manager => "Manager",
        }
    }
    /// Write, edit and discard shared drafts, upload attachments.
    pub fn can_draft(self) -> bool {
        self >= Role::Drafter
    }
    /// Send, forward and undo send.
    pub fn can_send(self) -> bool {
        self >= Role::User
    }
    /// Labels, archive, spam, trash, star, assign, shared signatures.
    pub fn can_organize(self) -> bool {
        self >= Role::User
    }
    pub fn can_manage_members(self) -> bool {
        self == Role::Manager
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub email: String,
    pub initials: String,
    /// One of the avatar palette names: blue, lilac, peach, green, gold, rose.
    pub color: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LabelInfo {
    pub id: String,
    pub name: String,
    /// Index into the label palette.
    pub color: i32,
    /// Conversations carrying this label that are unread for me.
    pub unread: i64,
    /// All conversations carrying this label (outside Trash and Spam).
    #[serde(default)]
    pub total: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FolderCounts {
    pub inbox_unread: i64,
    pub assigned_to_me: i64,
    pub drafts: i64,
    pub spam_unread: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InboxInfo {
    pub id: String,
    /// URL slug, e.g. "hello" for hello@studionorth.test.
    pub slug: String,
    pub address: String,
    pub aliases: Vec<AliasInfo>,
    pub display_name: String,
    pub mark: String,
    /// Square mailbox icon as a data URL, if an admin set one.
    pub icon: Option<String>,
    pub role: Role,
    pub counts: FolderCounts,
    pub labels: Vec<LabelInfo>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Me {
    pub user: Person,
    pub is_admin: bool,
    pub inboxes: Vec<InboxInfo>,
    /// Personal start page after sign-in.
    pub start_path: Option<String>,
}

// ---------------------------------------------------------------------------
// Threads
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Folder {
    Inbox,
    Starred,
    Assigned,
    Sent,
    Drafts,
    All,
    Spam,
    Trash,
}

impl Folder {
    pub fn parse(s: &str) -> Option<Folder> {
        Some(match s {
            "inbox" => Folder::Inbox,
            "starred" => Folder::Starred,
            "assigned" => Folder::Assigned,
            "sent" => Folder::Sent,
            "drafts" => Folder::Drafts,
            "all" => Folder::All,
            "spam" => Folder::Spam,
            "trash" => Folder::Trash,
            _ => return None,
        })
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Folder::Inbox => "inbox",
            Folder::Starred => "starred",
            Folder::Assigned => "assigned",
            Folder::Sent => "sent",
            Folder::Drafts => "drafts",
            Folder::All => "all",
            Folder::Spam => "spam",
            Folder::Trash => "trash",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Folder::Inbox => "Inbox",
            Folder::Starred => "Starred",
            Folder::Assigned => "Assigned to me",
            Folder::Sent => "Sent",
            Folder::Drafts => "Drafts",
            Folder::All => "All mail",
            Folder::Spam => "Spam",
            Folder::Trash => "Trash",
        }
    }
    pub const RAIL: [Folder; 8] = [
        Folder::Inbox,
        Folder::Starred,
        Folder::Assigned,
        Folder::Sent,
        Folder::Drafts,
        Folder::All,
        Folder::Spam,
        Folder::Trash,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Activity {
    Viewing,
    Replying,
    Typing,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PresenceEntry {
    pub person: Person,
    pub activity: Activity,
    /// Set for AI agents drafting on behalf of a person: "Claude (for Anna)".
    pub on_behalf_of: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThreadSummary {
    pub inbox_id: String,
    pub inbox_slug: String,
    pub thread_id: String,
    pub subject: String,
    pub snippet: String,
    /// Display names of participants, oldest first, deduplicated.
    pub senders: Vec<String>,
    pub sender_initials: String,
    pub sender_color: String,
    pub message_count: i64,
    pub latest_at: Millis,
    pub labels: Vec<String>,
    pub has_attachment: bool,
    pub unread: bool,
    pub starred: bool,
    pub in_inbox: bool,
    pub assignee: Option<Person>,
    pub active: Vec<PresenceEntry>,
    /// Shown on Sent rows: "To: maya@…".
    pub sent_to: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThreadPage {
    pub threads: Vec<ThreadSummary>,
    pub next_cursor: Option<String>,
    pub total: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Address {
    pub name: Option<String>,
    pub email: String,
}

impl Address {
    pub fn display(&self) -> String {
        match &self.name {
            Some(n) if !n.is_empty() => n.clone(),
            _ => self.email.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Attachment {
    pub blob_id: String,
    pub name: String,
    pub mime_type: String,
    pub size: i64,
    pub url: String,
    pub is_image: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub reply_to: Vec<Address>,
    pub subject: String,
    pub received_at: Millis,
    pub preview: String,
    /// Cleaned HTML, safe for a sandboxed iframe without scripts.
    pub html: String,
    pub text: String,
    pub has_remote_images: bool,
    pub attachments: Vec<Attachment>,
    pub unread: bool,
    pub is_sent: bool,
    /// For mail sent from PoPosta: who pressed Send.
    pub sent_by: Option<Person>,
    pub is_draft: bool,
    /// Recipients for replying to this particular message.
    #[serde(default)]
    pub reply_all: ReplyDefaults,
    #[serde(default)]
    pub reply_sender: ReplyDefaults,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DraftInfo {
    pub id: String,
    pub inbox_id: String,
    pub thread_id: Option<String>,
    pub editor: Person,
    pub from_address: String,
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
    pub updated_at: Millis,
    /// The email id this draft replies to.
    pub in_reply_to: Option<String>,
    pub attachments: Vec<OutgoingAttachment>,
}

/// A file uploaded for an outgoing message (a blob in the inbox's account).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OutgoingAttachment {
    pub blob_id: String,
    pub name: String,
    pub mime_type: String,
    pub size: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThreadDetail {
    pub inbox_id: String,
    pub inbox_slug: String,
    pub thread_id: String,
    pub subject: String,
    pub labels: Vec<String>,
    pub messages: Vec<Message>,
    pub in_inbox: bool,
    pub in_trash: bool,
    pub in_spam: bool,
    pub starred: bool,
    pub unread: bool,
    pub assignee: Option<Person>,
    pub seen_by: Vec<Person>,
    pub drafts: Vec<DraftInfo>,
    pub active: Vec<PresenceEntry>,
    /// Default recipients for reply-all and reply-to-sender, with own addresses removed.
    pub reply_all: ReplyDefaults,
    pub reply_sender: ReplyDefaults,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct ReplyDefaults {
    pub from_address: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub subject: String,
    pub in_reply_to: Option<String>,
}

// ---------------------------------------------------------------------------
// Actions, undo, send
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ThreadAction {
    Read,
    Unread,
    Archive,
    MoveToInbox,
    Trash,
    Untrash,
    Spam,
    NotSpam,
    DeleteForever,
    Star,
    Unstar,
    AddLabel { label_id: String },
    RemoveLabel { label_id: String },
    Assign { assignee_id: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActionRequest {
    pub inbox_id: String,
    pub thread_ids: Vec<String>,
    #[serde(flatten)]
    pub action: ThreadAction,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActionResult {
    pub undo_token: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MarkAllReadRequest {
    pub inbox_id: String,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct DraftInput {
    pub inbox_id: String,
    pub thread_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub from_address: String,
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    /// Rich-text body (HTML); sanitised on the server.
    pub body: String,
    #[serde(default)]
    pub attachments: Vec<OutgoingAttachment>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SendRequest {
    pub draft: DraftInput,
    /// Existing shared draft being sent (deleted on send).
    pub draft_id: Option<String>,
    pub archive: bool,
    /// Latest message id the sender saw; used to warn about colleagues' replies.
    pub seen_latest: Option<String>,
    /// Send even though a colleague replied meanwhile.
    pub force: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SendAccepted {
    pub pending_id: String,
    pub send_at: Millis,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SendConflict {
    pub message: String,
    pub by: Person,
    pub at: Millis,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UndoSendResult {
    pub draft: DraftInfo,
}

// ---------------------------------------------------------------------------
// Signatures: one per mailbox, plus an optional custom one per user
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SignatureSettings {
    /// The mailbox signature template (placeholders not filled in).
    pub mailbox: String,
    /// This user's custom template for the mailbox (may be empty).
    pub custom: String,
    pub use_custom: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MySignatureUpdate {
    pub use_custom: bool,
    /// New custom template; None keeps the stored one.
    pub custom: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MailboxSignatureUpdate {
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PreferencesUpdate {
    /// Start page after sign-in, e.g. "/i/all/inbox" or "/i/hello/label/x". None = default.
    pub start_path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UserMembershipUpdate {
    pub inbox_id: String,
    /// None removes the user from the mailbox.
    pub role: Option<Role>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AliasInfo {
    pub address: String,
    /// Shown as the From name when sending from this address; None = mailbox name.
    pub display_name: Option<String>,
}

// ---------------------------------------------------------------------------
// Labels
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LabelInput {
    pub name: String,
    pub color: i32,
}

// ---------------------------------------------------------------------------
// Admin
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Member {
    pub person: Option<Person>,
    pub email: String,
    pub role: Role,
    /// True while the invite has not been accepted by a first login.
    pub pending: bool,
    /// A bot (API key) rather than a person.
    #[serde(default)]
    pub bot: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AdminInbox {
    pub id: String,
    pub slug: String,
    pub address: String,
    pub display_name: String,
    pub domain: String,
    pub aliases: Vec<AliasInfo>,
    pub autolabel_mode: String,
    pub members: Vec<Member>,
    pub icon: Option<String>,
    pub signature: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IconRequest {
    /// PNG/JPEG/WebP data URL (the client crops and resizes it), or None to remove.
    pub data_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DomainInfo {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub sub_addressing: bool,
    /// DNS records to publish (zone-file lines from Stalwart).
    pub dns_zone: String,
    /// Mailboxes and aliases using this domain.
    pub addresses: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DomainRequest {
    pub name: String,
}

/// Invite a person to one or more mailboxes at once.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AdminInviteRequest {
    pub email: String,
    /// Each mailbox with its own role.
    pub mailboxes: Vec<InviteMailbox>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateInboxRequest {
    pub local_part: String,
    pub domain: String,
    pub display_name: String,
    pub signature_name: String,
    pub signature_body: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InviteRequest {
    pub emails: Vec<String>,
    pub role: Role,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RoleChange {
    pub email: String,
    pub role: Option<Role>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AliasRequest {
    pub address: String,
    #[serde(default)]
    pub display_name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InboxSettingsRequest {
    pub display_name: String,
    /// "existing" (default) or "create".
    pub autolabel_mode: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AdminOverview {
    pub inboxes: Vec<AdminInbox>,
    pub users: Vec<Person>,
    pub domains: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AuditPage {
    pub entries: Vec<AuditEntry>,
    pub total: i64,
    pub offset: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub at: Millis,
    pub actor: Option<String>,
    pub inbox: Option<String>,
    pub action: String,
    pub thread_id: Option<String>,
    pub detail: Option<String>,
    pub via: String,
}

// ---------------------------------------------------------------------------
// Sync and live events
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SyncResponse {
    /// True when the token is too old; the client must do a fresh first load.
    pub reset: bool,
    pub token: String,
    pub changed: Vec<ChangedThreads>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChangedThreads {
    pub inbox_id: String,
    pub thread_ids: Vec<String>,
}

/// Sent by clients over the WebSocket every 10 seconds (and on change).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    Presence {
        inbox_id: String,
        thread_id: Option<String>,
        activity: Option<Activity>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    Hello { token: String },
    ThreadsChanged { inbox_id: String, thread_ids: Vec<String>, new_threads: Vec<String> },
    ReadChanged { inbox_id: String, thread_ids: Vec<String> },
    Presence { inbox_id: String, thread_id: String, entries: Vec<PresenceEntry> },
    DraftChanged { inbox_id: String, thread_id: Option<String>, draft_id: String },
    DraftTakenOver { draft_id: String, by: Person },
    SendStatus { pending_id: String, status: String },
    MembershipChanged,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ApiError {
    pub error: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UserMembership {
    pub inbox_slug: String,
    pub inbox_name: String,
    pub role: Role,
}

/// A row of the admin's People list: someone who has signed in, or an
/// invitation nobody has signed in for yet (`pending`; `person.id` is empty
/// and `person.name` is the email).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AdminUser {
    pub person: Person,
    pub is_admin: bool,
    pub last_login: Option<Millis>,
    pub sessions: i64,
    pub memberships: Vec<UserMembership>,
    #[serde(default)]
    pub pending: bool,
    /// When a pending invitation expires.
    #[serde(default)]
    pub invite_expires: Option<Millis>,
}

/// One browser session, for the admin's user page.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    /// "Chrome 131 on macOS".
    pub browser: String,
    pub user_agent: Option<String>,
    pub ip: Option<String>,
    pub created_at: Millis,
    pub last_seen: Millis,
    pub expires_at: Millis,
    /// The admin's own current browser.
    pub current: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AdminUserDetail {
    pub user: AdminUser,
    pub sessions: Vec<SessionInfo>,
}

/// One mailbox and role in an invitation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InviteMailbox {
    pub inbox_id: String,
    pub role: Role,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AdminUserUpdate {
    pub is_admin: bool,
}

/// Sign-in provider settings as the admin UI sees them (never the secret).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AuthSettings {
    /// "database" (set here) or "environment" (poposta.env).
    pub source: String,
    pub issuer: String,
    pub client_id: String,
    pub has_secret: bool,
    pub redirect_uri: String,
    pub scopes: String,
    /// POPOSTA_AUTH_FROM_ENV is set: the UI can't change anything.
    pub env_override: bool,
    /// New values waiting for a successful test sign-in.
    pub pending: Option<PendingAuth>,
    /// The most recent test sign-in, passed or failed.
    pub last_test: Option<AuthTest>,
}

/// Outcome of a test sign-in against the provider.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AuthTest {
    /// Unix milliseconds.
    pub at: i64,
    pub ok: bool,
    /// Who signed in, or why it failed.
    pub message: String,
    pub issuer: String,
    pub client_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PendingAuth {
    pub issuer: String,
    pub client_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AuthSettingsInput {
    pub issuer: String,
    pub client_id: String,
    /// None (or empty) keeps the current secret.
    pub client_secret: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SystemInfo {
    pub version: String,
    pub public_url: String,
    pub oidc_issuer: String,
    pub first_admin: String,
    pub stalwart_url: String,
    pub stalwart_ok: bool,
    pub domains: Vec<String>,
    pub users: i64,
    pub inboxes: i64,
    pub messages: i64,
    pub pending_invites: i64,
    pub oidc_client_id: String,
    pub oidc_redirect_uri: String,
    pub oidc_scopes: String,
}

// ---------------------------------------------------------------------------
// Bots: API access with one key, roles per mailbox like people
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BotInfo {
    pub id: String,
    pub name: String,
    pub created_at: Millis,
    pub created_by: Option<String>,
    /// None: never expires.
    pub expires_at: Option<Millis>,
    pub expired: bool,
    /// None: no key (deleted, or never made).
    pub key: Option<BotKeyInfo>,
    pub memberships: Vec<UserMembership>,
    /// The viewer may rename it, change its expiry, and make or delete its key
    /// (PoPosta admins, and Managers of every mailbox the bot is in).
    pub can_manage: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BotKeyInfo {
    /// The first characters, e.g. "ppb_3kF9x2Qa".
    pub prefix: String,
    pub created_at: Millis,
    pub created_by: Option<String>,
    pub last_used: Option<Millis>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BotInput {
    pub name: String,
    pub expires_at: Option<Millis>,
    /// Only used when creating: the bot's first mailboxes and roles.
    #[serde(default)]
    pub memberships: Vec<UserMembershipUpdate>,
}

/// A new key, shown once.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BotKeyIssued {
    pub bot: BotInfo,
    pub key: String,
}

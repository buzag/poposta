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
    /// Profile picture URL (signed-in users only), when they set one.
    #[serde(default)]
    pub avatar: Option<String>,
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
    /// Conversations carrying this label that still wait in the Inbox (not
    /// archived, i.e. not done yet). The menu shows this number.
    #[serde(default)]
    pub open: i64,
    /// Of those, the ones unread for me.
    #[serde(default)]
    pub open_unread: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FolderCounts {
    pub inbox_unread: i64,
    pub assigned_to_me: i64,
    pub drafts: i64,
    pub spam_unread: i64,
    /// Conversations in the Inbox whose last message is from a person and
    /// has no answer yet (the same for the whole team).
    #[serde(default)]
    pub waiting: i64,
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
    Waiting,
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
            "waiting" => Folder::Waiting,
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
            Folder::Waiting => "waiting",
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
            Folder::Waiting => "Waiting for reply",
            Folder::Sent => "Sent",
            Folder::Drafts => "Drafts",
            Folder::All => "All mail",
            Folder::Spam => "Spam",
            Folder::Trash => "Trash",
        }
    }
    pub const RAIL: [Folder; 9] = [
        Folder::Inbox,
        Folder::Waiting,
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
    /// The lead sender's public picture (brand logo or Gravatar), via our server.
    #[serde(default)]
    pub sender_avatar: Option<String>,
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
    /// Outside sender's public picture (brand logo or Gravatar), via our server.
    #[serde(default)]
    pub sender_avatar: Option<String>,
    /// The picture is the domain's verified brand logo (BIMI).
    #[serde(default)]
    pub sender_brand: bool,
    /// Our mail server's check of the From domain: "pass", "fail" or none.
    #[serde(default)]
    pub sender_auth: Option<String>,
    /// The From domain (what "verified" refers to).
    #[serde(default)]
    pub sender_domain: String,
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
    /// Last sign-in or request (people), last API call (bots).
    #[serde(default)]
    pub last_active: Option<Millis>,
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
    /// Who else is signed in with the app open right now (people who share a
    /// mailbox with you).
    Online { people: Vec<Person> },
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
// Bots: one mailbox each, one key each; the key and its expiry are made
// together and can't be changed afterwards, only replaced.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BotInfo {
    pub id: String,
    pub name: String,
    /// Internal address, used where members are addressed by email.
    pub email: String,
    pub inbox_id: String,
    pub inbox_slug: String,
    pub inbox_name: String,
    pub inbox_address: String,
    pub role: Role,
    pub created_at: Millis,
    pub created_by: Option<String>,
    /// None: no key (revoked, or never made).
    pub key: Option<BotKeyInfo>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BotKeyInfo {
    /// The first characters, e.g. "ppb_3kF9x2Qa".
    pub prefix: String,
    pub created_at: Millis,
    pub created_by: Option<String>,
    /// None: never expires.
    pub expires_at: Option<Millis>,
    pub expired: bool,
    pub last_used: Option<Millis>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BotCreate {
    pub name: String,
    pub role: Role,
    /// Expiry of the first key; None never expires.
    pub expires_at: Option<Millis>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BotRename {
    pub name: String,
}

/// A new key replaces the old one, with its own expiry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BotKeyRequest {
    pub expires_at: Option<Millis>,
}

/// A new key, shown once.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BotKeyIssued {
    pub bot: BotInfo,
    pub key: String,
    /// Ready-to-paste instructions for an AI assistant, key included.
    pub prompt: String,
}

/// What a bot needs to know to use the MCP server, as one message to paste
/// into Claude, ChatGPT or another assistant. `base` is the server's URL;
/// `role` None gives a version that works for any role.
pub fn bot_prompt(base: &str, bot: &str, mailbox: &str, address: &str, role: Option<Role>, key: &str, expires: &str) -> String {
    let base = base.trim_end_matches('/');
    let who = match role {
        Some(Role::Viewer) => "with the Viewer role: you can read and search mail; you can't write drafts, send or change anything".to_string(),
        Some(Role::Drafter) => "with the Drafter role: you can read and search mail, and write, edit and discard shared drafts; you can't send or organize".to_string(),
        Some(r) => format!("with the {} role: you can read and search mail, write drafts, send, and organize conversations (labels, archive, star, assign)", r.label()),
        None => "with the role it was given in PoPosta (Viewer: read and search; Drafter: also write shared drafts; User: also send and organize). Call list_mailboxes to see what your role allows".to_string(),
    };
    let rules = match role {
        Some(Role::Viewer) => "Only read. Quote what you find and say which conversation it came from.",
        Some(Role::Drafter) => "Put every reply in a draft (create_draft with reply_to_thread_id); the team reviews and sends it in PoPosta.",
        _ => "Put replies in drafts (create_draft with reply_to_thread_id) so the team can review them. Only send (send_draft) or archive, label or assign when I ask for it explicitly.",
    };
    let setup = mcp_setup(base, &format!("poposta-{mailbox}"), key).text();
    format!(
        r#"You can work with the shared mailbox {address} in PoPosta through its MCP server. You act as the bot "{bot}" {who}.

MCP server: {base}/mcp  (Streamable HTTP, JSON-RPC 2.0, stateless; JSON responses)
Send on every request: Authorization: Bearer {key}
The key {expires}. Treat it as a secret: don't repeat it or show it to anyone.

If you can add MCP servers, add this one:
{setup}
Otherwise call it directly with HTTP POST to {base}/mcp (Content-Type: application/json), for example:
{{"jsonrpc":"2.0","id":1,"method":"tools/list"}}
{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"list_threads","arguments":{{"mailbox":"{mailbox}"}}}}}}

Tools: list_mailboxes, list_threads, search_threads, get_thread, create_draft, update_draft, delete_draft, send_draft, update_thread. Mailbox: "{mailbox}". Documentation: {base}/api/docs

{rules}

Start with list_mailboxes, then tell me what's new in the mailbox."#,
    )
}

/// Copy-paste commands that add PoPosta's MCP server, with a key, to the
/// common AI clients. `server` is the name the client lists it under.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct McpSetup {
    pub url: String,
    /// Claude Code (CLI).
    pub claude_code: String,
    /// OpenAI Codex CLI: the key lives in an environment variable.
    pub codex: String,
    /// Hermes Agent: a block for ~/.hermes/config.yaml.
    pub hermes: String,
    /// Any other MCP client: JSON for an "mcpServers" config.
    pub json: String,
}

/// "poposta-info" -> "POPOSTA_INFO_KEY".
fn env_var_for(server: &str) -> String {
    let mut v: String = server.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect();
    v.push_str("_KEY");
    v
}

pub fn mcp_setup(base: &str, server: &str, key: &str) -> McpSetup {
    let url = format!("{}/mcp", base.trim_end_matches('/'));
    let env = env_var_for(server);
    McpSetup {
        claude_code: format!(r#"claude mcp add --transport http {server} {url} --header "Authorization: Bearer {key}""#),
        codex: format!("export {env}={key}   # also add this line to your shell profile\ncodex mcp add {server} --url {url} --bearer-token-env-var {env}"),
        hermes: format!("mcp_servers:\n  {server}:\n    url: \"{url}\"\n    headers:\n      Authorization: \"Bearer {key}\"\n# then run /reload-mcp in Hermes"),
        json: format!(
            "{{\n  \"mcpServers\": {{\n    \"{server}\": {{\n      \"type\": \"http\",\n      \"url\": \"{url}\",\n      \"headers\": {{ \"Authorization\": \"Bearer {key}\" }}\n    }}\n  }}\n}}"
        ),
        url,
    }
}

impl McpSetup {
    /// All clients as one block of text.
    pub fn text(&self) -> String {
        format!(
            "Claude Code:\n{}\n\nCodex CLI:\n{}\n\nHermes Agent (~/.hermes/config.yaml):\n{}\n\nOther MCP clients (JSON config):\n{}\n",
            self.claude_code, self.codex, self.hermes, self.json
        )
    }
}

// ---------------------------------------------------------------------------
// Address book
// ---------------------------------------------------------------------------

/// An address book entry. Each mailbox has its own, shared by its team.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Contact {
    pub id: String,
    pub inbox_id: String,
    pub inbox_slug: String,
    pub email: String,
    pub name: String,
    /// Added from sent mail (not yet edited by hand).
    pub auto: bool,
    pub use_count: i32,
    pub last_used: Option<i64>,
}

impl Contact {
    /// "Name <email>", or just the email.
    pub fn recipient(&self) -> String {
        // Commas and semicolons separate recipients, so they can't be in the name.
        let name: String = self.name.chars().map(|c| if matches!(c, ',' | ';' | '<' | '>' | '"') { ' ' } else { c }).collect();
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() {
            self.email.clone()
        } else {
            format!("{name} <{}>", self.email)
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ContactInput {
    pub email: String,
    #[serde(default)]
    pub name: String,
}

/// A set of address book entries (e.g. to make them automatic again).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContactIds {
    pub ids: Vec<String>,
}

/// One line of a mailbox's activity feed: mail coming in, mail going out,
/// and what people and bots did.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActivityItem {
    pub at: Millis,
    /// "received", "sent" or an action such as "thread.archived".
    pub kind: String,
    /// Who did it (none for incoming mail).
    pub actor: Option<Person>,
    pub actor_is_bot: bool,
    /// What happened, e.g. "Archived" or "Labeled Invoices".
    pub text: String,
    /// The other side: the sender of incoming mail, the recipients of sent mail.
    pub who: String,
    pub subject: String,
    pub preview: String,
    pub thread_id: Option<String>,
    /// Sent mail: minutes since the last message that came in on the thread.
    pub response_minutes: Option<i64>,
}

/// A cropped profile picture from the browser (a JPEG data URL).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AvatarUpload {
    pub data_url: String,
}

// ---------------------------------------------------------------------------
// Health checks and diagnostics
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HealthStatus {
    Ok,
    Note,
    Warn,
    Fail,
}

impl HealthStatus {
    pub fn parse(s: &str) -> HealthStatus {
        match s {
            "fail" => HealthStatus::Fail,
            "warn" => HealthStatus::Warn,
            "note" => HealthStatus::Note,
            _ => HealthStatus::Ok,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            HealthStatus::Ok => "ok",
            HealthStatus::Note => "note",
            HealthStatus::Warn => "warn",
            HealthStatus::Fail => "fail",
        }
    }
}

/// One check the server ran (disk, a DNS record, a blocklist, the queue).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HealthCheck {
    pub id: String,
    /// server | dns | blocklists
    pub section: String,
    pub domain: Option<String>,
    pub status: HealthStatus,
    pub title: String,
    pub detail: String,
    /// Plain-language text shown to every user of the affected mailboxes.
    pub user_message: Option<String>,
    pub checked_at: Millis,
}

/// A problem every mailbox user should know about, so they can call an admin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HealthNotice {
    pub id: String,
    pub status: HealthStatus,
    pub message: String,
    /// Technical details to copy and send to the admin.
    pub details: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DiskUsage {
    pub path: String,
    pub used_bytes: i64,
    pub total_bytes: i64,
    /// At the growth rate of the last days; None when not growing.
    pub days_left: Option<f64>,
}

/// One line of a mailbox's health card, in plain words for every user.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MailboxHealthItem {
    /// server | storage | queue | blocklists | dns
    pub key: String,
    pub title: String,
    pub status: HealthStatus,
    pub detail: String,
}

/// The server's health as it affects one mailbox (GET /inboxes/{inbox}/health).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MailboxHealth {
    /// The worst item: Ok, Warn or Fail (notes count as Ok here).
    pub status: HealthStatus,
    pub items: Vec<MailboxHealthItem>,
    /// When the server last checked; None before the first run.
    pub checked_at: Option<Millis>,
}

/// How big the audit log is and how fast it grows (GET /admin/audit/size).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AuditSize {
    pub entries: i64,
    /// Table and indexes on disk.
    pub bytes: i64,
    /// The oldest entry.
    pub since: Option<Millis>,
    /// Entries per day over the last 30 days (or since the first entry).
    pub per_day: f64,
    /// Expected growth in a year at that rate.
    pub yearly_bytes: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Diagnostics {
    pub checks: Vec<HealthCheck>,
    pub disk: Vec<DiskUsage>,
    /// A run is in progress right now.
    pub running: bool,
}

// ---------------------------------------------------------------------------
// Mailbox statistics
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DayCount {
    /// YYYY-MM-DD (UTC)
    pub day: String,
    pub human: i64,
    pub automatic: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PersonStats {
    pub person: Person,
    pub replies: i64,
    pub median_response_secs: Option<i64>,
    /// In working hours, when the mailbox has them set.
    #[serde(default)]
    pub median_work_secs: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WaitingThread {
    pub thread_id: String,
    pub subject: String,
    pub from_name: String,
    pub from_email: String,
    /// The first unanswered message of the person's turn.
    pub since: Millis,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SenderCount {
    pub email: String,
    pub name: String,
    pub count: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MailboxStats {
    /// week | month
    pub period: String,
    pub since: Millis,
    pub received_human: i64,
    pub received_automatic: i64,
    pub received_bounces: i64,
    pub daily: Vec<DayCount>,
    /// Mail sent from the mailbox in the period.
    pub replies_team: i64,
    pub replies_mine: i64,
    /// Answers to a person's message, and their median time (wall clock).
    pub answered_team: i64,
    pub median_response_team_secs: Option<i64>,
    pub answered_mine: i64,
    pub median_response_mine_secs: Option<i64>,
    /// Working hours are set for the mailbox: the *_work_secs medians count
    /// only working time (days, hours, holidays).
    #[serde(default)]
    pub work_hours_set: bool,
    #[serde(default)]
    pub median_response_team_work_secs: Option<i64>,
    #[serde(default)]
    pub median_response_mine_work_secs: Option<i64>,
    /// Per person: only for PoPosta admins.
    pub people: Option<Vec<PersonStats>>,
    pub waiting_total: i64,
    pub waiting_over_day: i64,
    pub waiting_over_3_days: i64,
    pub waiting: Vec<WaitingThread>,
    pub top_automatic: Vec<SenderCount>,
    /// May correct "automatic" / "from a person" (User role and up).
    pub can_correct: bool,
}

/// "Mail from this sender is automatic" (or "is from a person").
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SenderKindUpdate {
    /// An address, or "@domain" for everything from that domain.
    pub sender: String,
    /// human | auto
    pub kind: String,
}

// ---------------------------------------------------------------------------
// Working hours
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HolidayInfo {
    /// YYYY-MM-DD
    pub day: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkHours {
    /// Not set: response times are wall-clock time; the rest are suggestions.
    pub configured: bool,
    /// IANA time zone, e.g. Europe/Budapest (empty when not set).
    pub timezone: String,
    /// 1 = Monday … 7 = Sunday
    pub days: Vec<u8>,
    /// "09:00"
    pub start: String,
    pub end: String,
    /// Two-letter country code for national public holidays.
    pub holiday_country: Option<String>,
    pub extra_days_off: Vec<String>,
    pub extra_work_days: Vec<String>,
    /// The next days off (public holidays and the mailbox's own).
    pub upcoming_holidays: Vec<HolidayInfo>,
    pub holiday_error: Option<String>,
    /// Managers and PoPosta admins.
    pub can_edit: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkHoursUpdate {
    /// false: remove the working hours (wall-clock time only).
    pub enabled: bool,
    pub timezone: String,
    pub days: Vec<u8>,
    pub start: String,
    pub end: String,
    pub holiday_country: Option<String>,
    pub extra_days_off: Vec<String>,
    pub extra_work_days: Vec<String>,
}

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
    /// Labels, archive, spam, trash, star, assign, shared signatures, team
    /// templates.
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
    /// Why the conversation is (or isn't) waiting for a reply.
    #[serde(default)]
    pub badge: Option<ThreadBadge>,
    /// In Trash or Spam: when it is deleted automatically.
    #[serde(default)]
    pub deletes_at: Option<Millis>,
    /// In Trash or Spam: kept by the retention rule until then (nobody can
    /// delete it forever before).
    #[serde(default)]
    pub retained_until: Option<Millis>,
}

/// A small marker in the list: does the conversation need an answer?
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadBadge {
    /// The last message is from a person and has no answer yet.
    NeedsReply,
    /// The last message from a person is a thank-you or closing note.
    NoReplyNeeded,
    /// Sent by a machine (notification, newsletter, receipt…).
    Automatic,
    /// An undeliverable-mail notice.
    Bounce,
    /// A DMARC or TLS report.
    Report,
}

impl ThreadBadge {
    pub fn label(self) -> &'static str {
        match self {
            ThreadBadge::NeedsReply => "Needs reply",
            ThreadBadge::NoReplyNeeded => "No reply needed",
            ThreadBadge::Automatic => "Automatic",
            ThreadBadge::Bounce => "Bounce",
            ThreadBadge::Report => "Report",
        }
    }

    /// Why: shown as the badge's tooltip.
    pub fn explain(self) -> &'static str {
        match self {
            ThreadBadge::NeedsReply => "The last message is from a person and nobody has answered it yet, so it is under Waiting for reply.",
            ThreadBadge::NoReplyNeeded => "The last message looks like a thank-you or closing note, so it is not under Waiting for reply.",
            ThreadBadge::Automatic => "Sent by an automated system (no-reply sender, newsletter, notification or receipt headers). It needs no answer, so it is not under Waiting for reply.",
            ThreadBadge::Bounce => "A mail server reports that a message could not be delivered. It needs no answer, so it is not under Waiting for reply.",
            ThreadBadge::Report => "A DMARC or TLS report from another mail server, read by PoPosta (Server health → Reports). It needs no answer.",
        }
    }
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
    #[serde(default)]
    pub badge: Option<ThreadBadge>,
    /// In Trash or Spam: when it is deleted automatically.
    #[serde(default)]
    pub deletes_at: Option<Millis>,
    /// Kept by the retention rule until then.
    #[serde(default)]
    pub retained_until: Option<Millis>,
    /// The sender of the newest message from outside (for "this sender is
    /// automatic / a person").
    #[serde(default)]
    pub last_sender: Option<String>,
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
    /// Assign one conversation to me, only while nobody has it.
    Take,
}

// ---------------------------------------------------------------------------
// Overview of all inboxes
// ---------------------------------------------------------------------------

/// Whose turn it is on a conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverviewStatus {
    /// For me to do.
    Mine,
    /// Needs a reply and nobody is on it.
    Free,
    /// A colleague is handling it.
    Team,
}

/// Why a conversation has its status.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverviewReason {
    AssignedToMe,
    MyDraft,
    /// `person` is writing a reply right now.
    Replying,
    /// Assigned to `person`.
    Assigned,
    /// `person` has a recent draft.
    HasDraft,
    /// A bot or a Drafter (`person`) wrote a draft that someone must send.
    DraftReady,
    Nobody,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OverviewItem {
    /// The conversation, or a new message not sent yet ("draft:<id>").
    pub thread: ThreadSummary,
    pub status: OverviewStatus,
    pub reason: OverviewReason,
    pub person: Option<Person>,
    /// Waiting since: the first unanswered message, else the latest activity.
    pub since: Millis,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OverviewInbox {
    pub inbox_id: String,
    pub mine: i64,
    pub free: i64,
    pub team: i64,
    /// Mine, then free, then team, each longest waiting first. Long lists
    /// are cut; the counts above are complete.
    pub items: Vec<OverviewItem>,
}

impl OverviewInbox {
    pub fn count(&self, status: OverviewStatus) -> i64 {
        match status {
            OverviewStatus::Mine => self.mine,
            OverviewStatus::Free => self.free,
            OverviewStatus::Team => self.team,
        }
    }
    pub fn total(&self) -> i64 {
        self.mine + self.free + self.team
    }

    /// The rows to show, of one status or all, in this order. With `few`,
    /// the first ones, plus those the server ranks that high in `ranked`:
    /// something urgent that just arrived is at the end here and would
    /// otherwise stay out of sight.
    pub fn rows(&self, status: Option<OverviewStatus>, few: Option<usize>, ranked: Option<&OverviewInbox>) -> Vec<&OverviewItem> {
        let wanted = |i: &&OverviewItem| status.is_none_or(|s| i.status == s);
        let few = few.unwrap_or(usize::MAX);
        let top: Vec<&str> = ranked.iter().flat_map(|r| r.items.iter().filter(wanted).take(few)).map(|i| i.thread.thread_id.as_str()).collect();
        let rows = self.items.iter().filter(wanted).enumerate();
        rows.filter(|(n, i)| *n < few || top.contains(&i.thread.thread_id.as_str())).map(|(_, i)| i).collect()
    }
}

/// Every mailbox I can open: those with something for me first, then those
/// with mail nobody has, then the rest.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct Overview {
    pub inboxes: Vec<OverviewInbox>,
}

impl Overview {
    /// Fresh data in the order already on the screen, so a live update
    /// doesn't move rows someone is reading. What is new goes to the end.
    pub fn in_order_of(mut self, shown: &Overview) -> Overview {
        let place = |id: &str| shown.inboxes.iter().position(|b| b.inbox_id == id && b.total() > 0).unwrap_or(usize::MAX);
        self.inboxes.sort_by_key(|b| place(&b.inbox_id));
        for b in &mut self.inboxes {
            if let Some(old) = shown.inboxes.iter().find(|o| o.inbox_id == b.inbox_id) {
                b.items.sort_by_key(|i| old.items.iter().position(|o| o.thread.thread_id == i.thread.thread_id).unwrap_or(usize::MAX));
            }
        }
        self
    }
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

// ---------------------------------------------------------------------------
// Templates: canned messages per mailbox, for the team or one person
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TemplateInfo {
    pub id: String,
    pub inbox_id: String,
    pub name: String,
    /// Only for the person who made it; otherwise the whole mailbox team.
    pub personal: bool,
    /// Used when the message has no subject yet; may be empty.
    pub subject: String,
    /// Rich text (sanitized HTML), without a signature.
    pub body: String,
    pub updated_at: i64,
    pub updated_by: Option<Person>,
    /// Whether this user may rename, change or delete it.
    pub can_edit: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct TemplateInput {
    pub name: String,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub body: String,
    /// Personal (only me) instead of a team template.
    #[serde(default)]
    pub personal: bool,
}

/// Changes the given fields; the others stay.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct TemplateUpdate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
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
    /// The mailbox that gets mail for addresses that don't exist on the domain.
    #[serde(default)]
    pub catch_all: Option<String>,
}

/// Catch-all for a domain: a mailbox address, or none to turn it off.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CatchAllRequest {
    pub mailbox: Option<String>,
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
// Bots and API keys: a named bot with one key, a role in every mailbox or
// in chosen ones, and admin permissions. It acts under its own name. The key
// and its expiry are made together and can't be changed, only replaced.
// ---------------------------------------------------------------------------

/// Admin permissions a bot can hold, besides its mailbox roles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotScope {
    /// Everything a PoPosta admin can do, bots and keys included.
    Admin,
    /// Create, change and delete mailboxes, aliases, signatures and members.
    Mailboxes,
    /// Add and delete mail domains, read their DNS records.
    Domains,
    /// See and invite people, sign them out, remove them.
    People,
    /// Server health of every mailbox, disk space, run the checks.
    Health,
    /// Read the audit log.
    Audit,
}

impl BotScope {
    pub const ALL: [BotScope; 6] = [BotScope::Admin, BotScope::Mailboxes, BotScope::Domains, BotScope::People, BotScope::Health, BotScope::Audit];
    pub fn as_str(self) -> &'static str {
        match self {
            BotScope::Admin => "admin",
            BotScope::Mailboxes => "mailboxes",
            BotScope::Domains => "domains",
            BotScope::People => "people",
            BotScope::Health => "health",
            BotScope::Audit => "audit",
        }
    }
    pub fn parse(s: &str) -> Option<BotScope> {
        BotScope::ALL.into_iter().find(|x| x.as_str() == s)
    }
    pub fn label(self) -> &'static str {
        match self {
            BotScope::Admin => "Full admin",
            BotScope::Mailboxes => "Set up mailboxes",
            BotScope::Domains => "Set up domains",
            BotScope::People => "Manage people",
            BotScope::Health => "View diagnostics",
            BotScope::Audit => "Read the audit log",
        }
    }
    pub fn help(self) -> &'static str {
        match self {
            BotScope::Admin => "Everything a PoPosta admin can do: domains, mailboxes, people, sign-in settings, bots and keys",
            BotScope::Mailboxes => "Create, change and delete mailboxes, their aliases, signatures and members",
            BotScope::Domains => "Add and delete mail domains and read the DNS records to publish",
            BotScope::People => "List and invite people, sign them out, remove them (not admin rights)",
            BotScope::Health => "Server health of every mailbox, disk space and mailbox sizes; run the checks",
            BotScope::Audit => "Read the audit log of every mailbox",
        }
    }
}

/// A mailbox a bot was given, with its role there.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BotMailbox {
    pub inbox_id: String,
    pub slug: String,
    pub name: String,
    pub address: String,
    pub role: Role,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BotMailboxRole {
    /// Mailbox id, slug or address.
    pub inbox_id: String,
    pub role: Role,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BotInfo {
    pub id: String,
    pub name: String,
    /// Internal address, used where members are addressed by email.
    pub email: String,
    /// A role in every mailbox, new ones included; None: only `mailboxes`.
    pub all_mailboxes: Option<Role>,
    /// Chosen mailboxes; their role wins over `all_mailboxes`.
    pub mailboxes: Vec<BotMailbox>,
    pub scopes: Vec<BotScope>,
    pub created_at: Millis,
    pub created_by: Option<String>,
    /// None: no key (revoked, or never made).
    pub key: Option<BotKeyInfo>,
}

impl BotInfo {
    /// "Drafter in all mailboxes · User in sales@ · Set up domains".
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.scopes.contains(&BotScope::Admin) {
            parts.push("Full admin".to_string());
        }
        if let Some(r) = self.all_mailboxes {
            parts.push(format!("{} in all mailboxes", r.label()));
        }
        for m in &self.mailboxes {
            parts.push(format!("{} in {}", m.role.label(), m.address));
        }
        for s in self.scopes.iter().filter(|s| **s != BotScope::Admin) {
            parts.push(s.label().to_string());
        }
        if parts.is_empty() {
            "No access yet".into()
        } else {
            parts.join(" · ")
        }
    }
}

/// A bot as one mailbox's admin page shows it: its role there.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MailboxBot {
    pub id: String,
    pub name: String,
    pub role: Role,
    /// The role comes from "every mailbox", not from this one.
    pub everywhere: bool,
    /// Admin permissions that reach this mailbox (full admin, set up mailboxes).
    pub scopes: Vec<BotScope>,
    /// It has a key that works.
    pub active: bool,
    pub last_used: Option<Millis>,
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

/// A new bot with its first key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BotCreate {
    pub name: String,
    pub all_mailboxes: Option<Role>,
    #[serde(default)]
    pub mailboxes: Vec<BotMailboxRole>,
    #[serde(default)]
    pub scopes: Vec<BotScope>,
    /// Expiry of the first key; None never expires.
    pub expires_at: Option<Millis>,
}

/// A bot's name and access, replaced as a whole.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BotUpdate {
    pub name: String,
    pub all_mailboxes: Option<Role>,
    #[serde(default)]
    pub mailboxes: Vec<BotMailboxRole>,
    #[serde(default)]
    pub scopes: Vec<BotScope>,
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
/// `bot` None gives a generic version.
pub fn bot_prompt(base: &str, bot: Option<&BotInfo>, key: &str, expires: &str) -> String {
    let base = base.trim_end_matches('/');
    let name = bot.map(|b| b.name.clone()).unwrap_or_else(|| "BOT NAME".into());
    let access = bot.map(|b| b.summary()).unwrap_or_else(|| "as set on its page in PoPosta".into());
    let top = bot
        .map(|b| b.mailboxes.iter().map(|m| m.role).chain(b.all_mailboxes).max())
        .unwrap_or(Some(Role::User));
    let admin = bot.is_some_and(|b| !b.scopes.is_empty());
    let example = bot.and_then(|b| b.mailboxes.first().map(|m| m.slug.clone())).unwrap_or_else(|| "MAILBOX".into());
    let server = bot.map(|b| bot_server_name(&b.name)).unwrap_or_else(|| "poposta".into());
    let mut rules = vec![match top {
        None => "You have no mailbox access, so leave mail alone.",
        Some(Role::Viewer) => "In the mailboxes: only read. Quote what you find and say which conversation it came from.",
        Some(Role::Drafter) => "In the mailboxes: put every reply in a draft (create_draft with reply_to_thread_id); the team reviews and sends it in PoPosta.",
        _ => "In the mailboxes: put replies in drafts (create_draft with reply_to_thread_id) so the team can review them. Only send (send_draft) or archive, label or assign when I ask for it explicitly.",
    }];
    if admin {
        rules.push("Admin tools: start with server_info. Deleting things is permanent: ask me before you delete anything.");
    }
    let setup = mcp_setup(base, &server, key).text();
    format!(
        r#"You can work with PoPosta, a shared-mailbox app, through its MCP server. You act as the bot "{name}", and everything you do is shown under that name. Your access: {access}.

MCP server: {base}/mcp  (Streamable HTTP, JSON-RPC 2.0, stateless; JSON responses)
Send on every request: Authorization: Bearer {key}
The key {expires}. Treat it as a secret: don't repeat it or show it to anyone.

If you can add MCP servers, add this one:
{setup}
Otherwise call it directly with HTTP POST to {base}/mcp (Content-Type: application/json), for example:
{{"jsonrpc":"2.0","id":1,"method":"tools/list"}}
{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"list_threads","arguments":{{"mailbox":"{example}"}}}}}}

tools/list shows exactly what you may use. Documentation: {base}/api/docs

{rules}

Start with list_mailboxes{admin_start}, then tell me what you can do here."#,
        rules = rules.join("\n"),
        admin_start = if admin { " and server_info" } else { "" },
    )
}

/// The name an AI client lists a bot's MCP server under:
/// "Claude for Anna" -> "poposta-claude-for-anna".
pub fn bot_server_name(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    let s = s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    let s: String = s.chars().take(40).collect();
    if s.is_empty() { "poposta".into() } else { format!("poposta-{s}") }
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

/// The server's health as it affects one mailbox (GET /inboxes/{inbox}/health),
/// for everyone who uses the mailbox.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MailboxHealth {
    pub address: String,
    pub display_name: String,
    pub domain: String,
    /// The worst check: Ok, Warn or Fail (notes count as Ok here).
    pub status: HealthStatus,
    /// The mail server and the outgoing queue.
    pub server: Vec<HealthCheck>,
    pub disks: Vec<DiskUsage>,
    /// What this mailbox takes on disk (measured every 15 minutes).
    pub mailbox_bytes: Option<i64>,
    /// Spam blocklists: the server's address and the mailbox's domain.
    pub blocklists: Vec<HealthCheck>,
    /// DNS records of the mailbox's domain and of the mail server's name.
    pub dns: Vec<HealthCheck>,
    /// When the server last checked; None before the first run.
    pub checked_at: Option<Millis>,
    /// PoPosta admins may start a new check.
    pub can_run: bool,
}

/// One mailbox's size and health, for the admin mailbox list.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MailboxUsage {
    pub inbox_id: String,
    pub slug: String,
    pub bytes: Option<i64>,
    pub status: HealthStatus,
}

/// GET /admin/storage: the disk and every mailbox the caller manages.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StorageOverview {
    pub disks: Vec<DiskUsage>,
    pub mailboxes: Vec<MailboxUsage>,
    /// When the mailbox sizes were measured.
    pub measured_at: Option<Millis>,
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
// Message retention
// ---------------------------------------------------------------------------

/// How long mail is kept: at least `min_days` after it was sent or received,
/// even in Trash (0 = it may be deleted at once). Trash is emptied
/// automatically `trash_days` after a message was put there, but never
/// before its retention ends.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RetentionSettings {
    pub min_days: i32,
    /// A mailbox follows the server-wide rule (always true for that rule itself).
    pub inherit: bool,
    /// The server-wide rule.
    pub global_days: i32,
    pub trash_days: i32,
    /// PoPosta admins only.
    pub can_edit: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RetentionUpdate {
    /// A mailbox: follow the server-wide rule (`min_days` is ignored).
    pub inherit: bool,
    pub min_days: i32,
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

/// Hours of one day of the week.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DayHours {
    /// 1 = Monday … 7 = Sunday
    pub day: u8,
    /// A working day.
    pub on: bool,
    /// "09:00"
    pub start: String,
    pub end: String,
}

/// Where a mailbox's working hours come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkHoursSource {
    /// Not set anywhere: response times are wall-clock time.
    None,
    /// The server-wide setting.
    Server,
    /// The mailbox's own setting.
    Own,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkHours {
    /// Where the hours shown come from. For the server-wide setting itself:
    /// `Server` when set, `None` when not.
    pub source: WorkHoursSource,
    /// The server-wide setting is set (mailboxes can follow it).
    pub server_configured: bool,
    /// IANA time zone, e.g. Europe/Budapest (empty when not set).
    pub timezone: String,
    /// Monday … Sunday, always 7.
    pub week: Vec<DayHours>,
    /// Two-letter country code for national public holidays.
    pub holiday_country: Option<String>,
    /// Days off on top of the public holidays, with an optional note.
    pub extra_days_off: Vec<HolidayInfo>,
    /// Days worked although they are normally off (e.g. a Saturday).
    pub extra_work_days: Vec<HolidayInfo>,
    /// The next days off (public holidays and extra days off).
    pub upcoming_holidays: Vec<HolidayInfo>,
    /// The next extra working days.
    pub upcoming_work_days: Vec<HolidayInfo>,
    /// The country's public holidays this year and next (for checking).
    pub public_holidays: Vec<HolidayInfo>,
    pub holiday_error: Option<String>,
    /// Managers and PoPosta admins (the server-wide setting: admins).
    pub can_edit: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkHoursUpdate {
    /// `Own`: save these hours. `Server`: a mailbox follows the server-wide
    /// setting (its own is removed). `None`: no working hours (the
    /// server-wide setting only).
    pub mode: WorkHoursSource,
    pub timezone: String,
    /// Monday … Sunday.
    pub week: Vec<DayHours>,
    pub holiday_country: Option<String>,
    pub extra_days_off: Vec<HolidayInfo>,
    pub extra_work_days: Vec<HolidayInfo>,
}

// ---------------------------------------------------------------------------
// Backup
// ---------------------------------------------------------------------------

/// Automatic backup to an S3-compatible server. The secret key is never
/// sent back: `secret_set` says whether one is stored.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BackupSettings {
    pub enabled: bool,
    /// https://s3.example.com
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    /// Folder inside the bucket, e.g. "poposta/".
    pub prefix: String,
    pub access_key: String,
    pub secret_set: bool,
    /// bucket in the path (MinIO, Garage and most self-hosted servers)
    /// rather than in the host name.
    pub path_style: bool,
    /// Daily at "03:00" in `timezone`.
    pub time: String,
    pub timezone: String,
    /// Backups kept on the server; older ones are deleted.
    pub keep_last: u32,
    /// "incremental", "copies" or "single" (see `BackupMode`).
    pub mode: String,
}

/// How backups are stored on the S3 server.
pub mod backup_mode {
    /// A small daily database file; each mail file uploaded once.
    pub const INCREMENTAL: &str = "incremental";
    /// A full copy every time, the newest `keep_last` kept.
    pub const COPIES: &str = "copies";
    /// One full copy, overwritten every time (history is the S3 server's job).
    pub const SINGLE: &str = "single";
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BackupSettingsUpdate {
    pub enabled: bool,
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub prefix: String,
    pub access_key: String,
    /// Empty: keep the stored one.
    pub secret_key: String,
    pub path_style: bool,
    pub time: String,
    pub timezone: String,
    pub keep_last: u32,
    #[serde(default = "default_backup_mode")]
    pub mode: String,
}

fn default_backup_mode() -> String {
    backup_mode::INCREMENTAL.into()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BackupRun {
    pub id: i64,
    /// Unix milliseconds.
    pub started_at: i64,
    pub finished_at: Option<i64>,
    /// "schedule" or "manual"
    pub trigger: String,
    /// "running", "ok" or "failed"
    pub status: String,
    /// Where it is on the S3 server: bucket/folder/file.
    pub location: Option<String>,
    pub size_bytes: Option<i64>,
    pub databases: Vec<String>,
    pub error: Option<String>,
    /// The mode it ran in.
    #[serde(default)]
    pub mode: String,
    /// E.g. "12 new mail files (3.4 MB), 4,896 in all".
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BackupDatabase {
    pub name: String,
    pub size_bytes: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BackupOverview {
    /// None until the S3 server is set up.
    pub settings: Option<BackupSettings>,
    pub runs: Vec<BackupRun>,
    /// The databases a backup takes now, with their size.
    pub databases: Vec<BackupDatabase>,
    /// The mail itself is in this Postgres (Stalwart's database is there).
    pub mail_included: bool,
    /// The backup tools (pg_dumpall, gzip) can't be used, and why.
    pub tools_error: Option<String>,
    /// Unix milliseconds of the next automatic backup.
    pub next_run: Option<i64>,
}

// ---------------------------------------------------------------------------
// Notifications (Web Push)
// ---------------------------------------------------------------------------

/// A device (browser or installed app) that gets notifications.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PushDevice {
    pub id: String,
    /// "iPhone", "Android", "Chrome on Mac"…
    pub device: String,
    pub endpoint: String,
    /// Unix milliseconds.
    pub created_at: i64,
    pub last_sent_at: Option<i64>,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NotifyMailbox {
    pub inbox_id: String,
    pub name: String,
    pub address: String,
    /// "all": every new message; "new": new conversations only; "mine":
    /// conversations assigned to me; "off".
    pub mode: String,
    /// Leave out automatic mail (newsletters, notifications) and bounces.
    pub people_only: bool,
    /// Only during the mailbox's working hours.
    pub work_hours_only: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NotifySettings {
    /// VAPID public key (base64url) for PushManager.subscribe.
    pub public_key: String,
    /// Push needs HTTPS: false while PoPosta runs on plain http://.
    pub push_available: bool,
    /// Sender and subject in the notification (else just "New mail").
    pub show_preview: bool,
    pub devices: Vec<PushDevice>,
    pub mailboxes: Vec<NotifyMailbox>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NotifyUpdate {
    pub show_preview: bool,
    pub mailboxes: Vec<NotifyMailbox>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PushSubscribe {
    pub endpoint: String,
    /// base64url keys from PushSubscription.toJSON().keys
    pub p256dh: String,
    pub auth: String,
    pub device: String,
}

/// DMARC aggregate and TLS-RPT reports about a mailbox's domain
/// (GET /inboxes/{inbox}/reports), read from the report mails.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MailReports {
    pub domain: String,
    /// "archive" or "delete": what happens to a report mail once read.
    pub after_read: String,
    /// PoPosta admins may change `after_read`.
    pub can_edit: bool,
    /// The period of the summaries, in days.
    pub days: i64,
    pub dmarc: DmarcSummary,
    pub tls: TlsSummary,
    /// The newest reports, newest first.
    pub reports: Vec<MailReport>,
    /// Report mails that couldn't be read (they stay in the mailbox).
    pub unreadable: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DmarcSummary {
    pub reports: i64,
    /// Organisations that sent reports (Google, Microsoft, …).
    pub reporters: Vec<String>,
    pub messages: i64,
    /// Messages that passed DMARC (aligned DKIM or SPF).
    pub passed: i64,
    /// Sending addresses, most messages first.
    pub sources: Vec<DmarcSource>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DmarcSource {
    pub ip: String,
    pub messages: i64,
    pub passed: i64,
    /// This mail server's own address.
    pub ours: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TlsSummary {
    pub reports: i64,
    pub reporters: Vec<String>,
    pub successful: i64,
    pub failed: i64,
    pub failures: Vec<TlsFailure>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TlsFailure {
    /// e.g. "certificate-expired", "sts-policy-fetch-error".
    pub result: String,
    pub mx: String,
    pub sending_ip: String,
    pub sessions: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MailReport {
    pub id: i64,
    /// "dmarc" or "tlsrpt".
    pub kind: String,
    pub org: String,
    pub report_id: String,
    pub begins: Millis,
    pub ends: Millis,
    /// DMARC: messages; TLS: sessions.
    pub total: i64,
    pub failed: i64,
    /// DMARC: the published policy (p=…).
    pub policy: String,
    pub dmarc_rows: Vec<DmarcRow>,
    pub tls_failures: Vec<TlsFailure>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DmarcRow {
    pub ip: String,
    pub count: i64,
    pub header_from: String,
    /// What the receiver did: none, quarantine, reject.
    pub disposition: String,
    /// DMARC-aligned results: pass / fail.
    pub dkim: String,
    pub spf: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReportSettingsUpdate {
    /// "archive" or "delete".
    pub after_read: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str) -> OverviewItem {
        let thread = ThreadSummary {
            inbox_id: String::new(),
            inbox_slug: String::new(),
            thread_id: id.into(),
            subject: String::new(),
            snippet: String::new(),
            senders: vec![],
            sender_initials: String::new(),
            sender_color: String::new(),
            message_count: 1,
            latest_at: 0,
            labels: vec![],
            has_attachment: false,
            unread: false,
            starred: false,
            in_inbox: true,
            assignee: None,
            active: vec![],
            sent_to: None,
            sender_avatar: None,
            badge: None,
            deletes_at: None,
            retained_until: None,
        };
        OverviewItem { thread, status: OverviewStatus::Free, reason: OverviewReason::Nobody, person: None, since: 0 }
    }

    fn inbox(id: &str, items: &[&str]) -> OverviewInbox {
        OverviewInbox { inbox_id: id.into(), mine: 0, free: items.len() as i64, team: 0, items: items.iter().map(|i| item(i)).collect() }
    }

    #[test]
    fn live_updates_keep_the_order_on_screen() {
        let shown = Overview { inboxes: vec![inbox("a", &["1", "2", "3"]), inbox("b", &["4"]), inbox("quiet", &[])] };
        // Mailbox b moved up, 9 is the longest waiting, 2 is done, "quiet" got mail.
        let fresh = Overview { inboxes: vec![inbox("b", &["4"]), inbox("quiet", &["7"]), inbox("a", &["9", "3", "1"])] };
        let out = fresh.in_order_of(&shown);
        let ids: Vec<_> = out.inboxes.iter().map(|b| b.inbox_id.as_str()).collect();
        assert_eq!(ids, ["a", "b", "quiet"]);
        let rows: Vec<_> = out.inboxes[0].items.iter().map(|i| i.thread.thread_id.as_str()).collect();
        assert_eq!(rows, ["1", "3", "9"]);
    }

    #[test]
    fn a_short_list_still_shows_what_is_urgent() {
        let ids = |rows: Vec<&OverviewItem>| rows.iter().map(|i| i.thread.thread_id.clone()).collect::<Vec<_>>();
        // 9 just arrived and the server puts it first; on the screen it is last.
        let shown = inbox("a", &["1", "2", "3", "4", "9"]);
        let ranked = inbox("a", &["9", "1", "2", "3", "4"]);
        assert_eq!(ids(shown.rows(None, Some(2), Some(&ranked))), ["1", "2", "9"]);
        assert_eq!(ids(shown.rows(None, Some(2), None)), ["1", "2"]);
        assert_eq!(ids(shown.rows(None, None, Some(&ranked))), ["1", "2", "3", "4", "9"]);
        // The same order: nothing extra.
        assert_eq!(ids(ranked.rows(None, Some(2), Some(&ranked))), ["9", "1"]);
        assert!(shown.rows(Some(OverviewStatus::Mine), Some(2), Some(&ranked)).is_empty());
    }
}

-- PoPosta schema. Mail itself lives in Stalwart; this database owns identity,
-- permissions, per-user read state, drafts, undo, events and the audit log.

CREATE TABLE users (
    id            uuid PRIMARY KEY,
    oidc_issuer   text NOT NULL,
    oidc_subject  text NOT NULL,
    email         text NOT NULL,
    name          text NOT NULL,
    is_admin      boolean NOT NULL DEFAULT false,
    last_login    timestamptz,
    created_at    timestamptz NOT NULL DEFAULT now(),
    UNIQUE (oidc_issuer, oidc_subject)
);
CREATE UNIQUE INDEX users_email ON users (lower(email));

CREATE TABLE sessions (
    id                 text PRIMARY KEY,            -- sha256 of the cookie token
    user_id            uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    client             text NOT NULL DEFAULT 'web',
    idp_refresh_token  text,
    idp_checked_at     timestamptz NOT NULL DEFAULT now(),
    expires_at         timestamptz NOT NULL,
    created_at         timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE login_states (
    state          text PRIMARY KEY,
    pkce_verifier  text NOT NULL,
    nonce          text NOT NULL,
    return_to      text,
    created_at     timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE inboxes (
    id                     uuid PRIMARY KEY,
    slug                   text NOT NULL UNIQUE,
    address                text NOT NULL UNIQUE,
    display_name           text NOT NULL,
    domain                 text NOT NULL,
    stalwart_principal_id  text NOT NULL,
    stalwart_account_id    text,
    autolabel_mode         text NOT NULL DEFAULT 'existing',   -- existing | create
    label_cap              int  NOT NULL DEFAULT 200,
    created_at             timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE inbox_aliases (
    inbox_id  uuid NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    address   text NOT NULL UNIQUE,
    PRIMARY KEY (inbox_id, address)
);

CREATE TABLE invites (
    email       text NOT NULL,
    inbox_id    uuid NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    role        text NOT NULL,
    invited_by  uuid REFERENCES users(id) ON DELETE SET NULL,
    expires_at  timestamptz NOT NULL,
    PRIMARY KEY (email, inbox_id)
);

CREATE TABLE memberships (
    principal_id  uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    inbox_id      uuid NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    role          text NOT NULL,
    notify_mode   text NOT NULL DEFAULT 'all',
    PRIMARY KEY (principal_id, inbox_id)
);

-- Cache of Stalwart mailboxes (labels are mailboxes).
CREATE TABLE mailboxes (
    inbox_id    uuid NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    mailbox_id  text NOT NULL,
    name        text NOT NULL,
    role        text,
    PRIMARY KEY (inbox_id, mailbox_id)
);

CREATE TABLE label_colors (
    inbox_id  uuid NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    label_id  text NOT NULL,
    color     int  NOT NULL,
    PRIMARY KEY (inbox_id, label_id)
);

-- Screen-ready index of every message, kept in step with Stalwart via JMAP changes.
CREATE TABLE mail_index (
    inbox_id        uuid NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    email_id        text NOT NULL,
    thread_id       text NOT NULL,
    received_at     timestamptz NOT NULL,
    mailbox_ids     text[] NOT NULL,
    keywords        text[] NOT NULL,
    from_name       text,
    from_email      text NOT NULL DEFAULT '',
    to_json         jsonb NOT NULL DEFAULT '[]',
    cc_json         jsonb NOT NULL DEFAULT '[]',
    subject         text NOT NULL DEFAULT '',
    preview         text NOT NULL DEFAULT '',
    has_attachment  boolean NOT NULL DEFAULT false,
    message_id      text,
    -- Derived from mailbox roles at index time.
    is_sent         boolean NOT NULL DEFAULT false,
    is_draft        boolean NOT NULL DEFAULT false,
    in_inbox        boolean NOT NULL DEFAULT false,
    in_trash        boolean NOT NULL DEFAULT false,
    in_spam         boolean NOT NULL DEFAULT false,
    labels          text[] NOT NULL DEFAULT '{}',   -- user mailboxes (labels)
    PRIMARY KEY (inbox_id, email_id)
);
CREATE INDEX mail_index_thread ON mail_index (inbox_id, thread_id);
CREATE INDEX mail_index_received ON mail_index (inbox_id, received_at DESC);
-- Unread counting looks only at mail that can be unread.
CREATE INDEX mail_index_unread ON mail_index (inbox_id, received_at) WHERE NOT is_sent AND NOT is_draft;

CREATE TABLE mail_sync_state (
    inbox_id     uuid PRIMARY KEY REFERENCES inboxes(id) ON DELETE CASCADE,
    email_state  text,
    synced_at    timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE assignments (
    inbox_id     uuid NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    thread_id    text NOT NULL,
    assignee_id  uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    assigned_by  uuid REFERENCES users(id) ON DELETE SET NULL,
    reason       text,
    at           timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (inbox_id, thread_id)
);

CREATE TABLE signatures (
    id          uuid PRIMARY KEY,
    inbox_id    uuid NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    name        text NOT NULL,
    body_html   text NOT NULL,
    updated_by  uuid REFERENCES users(id) ON DELETE SET NULL,
    updated_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE signature_choices (
    user_id       uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    inbox_id      uuid NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    signature_id  uuid REFERENCES signatures(id) ON DELETE SET NULL,
    PRIMARY KEY (user_id, inbox_id)
);

-- Per-user read state. Stalwart's $seen flag is ignored.
CREATE TABLE user_reads (
    user_id   uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    inbox_id  uuid NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    email_id  text NOT NULL,
    read_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, inbox_id, email_id)
);

CREATE TABLE read_watermarks (
    user_id      uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    inbox_id     uuid NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    read_before  timestamptz NOT NULL,
    PRIMARY KEY (user_id, inbox_id)
);

-- "Mark unread" on a message that is under the watermark.
CREATE TABLE unread_exceptions (
    user_id   uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    inbox_id  uuid NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    email_id  text NOT NULL,
    PRIMARY KEY (user_id, inbox_id, email_id)
);

-- Shared drafts: visible to the whole inbox, one editor at a time.
CREATE TABLE drafts (
    id                uuid PRIMARY KEY,
    inbox_id          uuid NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    thread_id         text,
    in_reply_to       text,
    editor_id         uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_by        uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    from_address      text NOT NULL,
    to_field          text NOT NULL DEFAULT '',
    cc_field          text NOT NULL DEFAULT '',
    bcc_field         text NOT NULL DEFAULT '',
    subject           text NOT NULL DEFAULT '',
    body              text NOT NULL DEFAULT '',
    signature_id      uuid REFERENCES signatures(id) ON DELETE SET NULL,
    stalwart_email_id text,
    stalwart_synced   boolean NOT NULL DEFAULT false,
    updated_at        timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX drafts_thread ON drafts (inbox_id, thread_id);

CREATE TABLE pending_sends (
    id              uuid PRIMARY KEY,
    inbox_id        uuid NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    principal_id    uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    draft_email_id  text NOT NULL,
    thread_id       text,
    payload         jsonb NOT NULL,             -- DraftInput, to reopen on undo
    send_at         timestamptz NOT NULL,
    archive_after   boolean NOT NULL DEFAULT false,
    status          text NOT NULL DEFAULT 'pending',   -- pending | sending | sent | canceled | failed
    error           text,
    created_at      timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX pending_sends_due ON pending_sends (send_at) WHERE status = 'pending';

CREATE TABLE undo_actions (
    id           uuid PRIMARY KEY,
    user_id      uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    inbox_id     uuid NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    inverse_ops  jsonb NOT NULL,
    expires_at   timestamptz NOT NULL
);

-- Change feed (sync tokens are event ids). Kept 7 days.
CREATE TABLE events (
    id         bigserial PRIMARY KEY,
    type       text NOT NULL,
    inbox_id   uuid,
    user_id    uuid,
    thread_ids text[] NOT NULL DEFAULT '{}',
    actor_id   uuid,
    at         timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX events_at ON events (at);

-- Append-only audit log.
CREATE TABLE audit_log (
    id            bigserial PRIMARY KEY,
    at            timestamptz NOT NULL DEFAULT now(),
    principal_id  uuid REFERENCES users(id) ON DELETE SET NULL,
    key_id        text,
    inbox_id      uuid REFERENCES inboxes(id) ON DELETE SET NULL,
    action        text NOT NULL,
    email_id      text,
    thread_id     text,
    reason        text,
    via           text NOT NULL DEFAULT 'web'
);
CREATE INDEX audit_log_at ON audit_log (at DESC);
CREATE INDEX audit_log_thread ON audit_log (inbox_id, thread_id) WHERE thread_id IS NOT NULL;

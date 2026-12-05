-- Statistics: every received message is classified once, when it is indexed.
--   kind:    'human' (a person wrote it, it may need an answer),
--            'auto' (notifications, newsletters, receipts: no answer needed),
--            'bounce' (delivery failure reports). NULL for sent mail and drafts.
--   closing: a short "thank you" / "ok, got it" that needs no answer.
ALTER TABLE mail_index ADD COLUMN kind text;
ALTER TABLE mail_index ADD COLUMN closing boolean NOT NULL DEFAULT false;
-- Threads with mail in the Inbox: "Waiting for reply" looks only at these.
CREATE INDEX mail_index_in_inbox ON mail_index (inbox_id, thread_id) WHERE in_inbox;

-- Corrections made by people ("this sender is automatic" / "not automatic").
-- sender is an address (anna@example.com) or a whole domain (@example.com).
CREATE TABLE sender_kinds (
    inbox_id  uuid NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    sender    text NOT NULL,
    kind      text NOT NULL,
    set_by    uuid REFERENCES users(id) ON DELETE SET NULL,
    set_at    timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (inbox_id, sender)
);

-- Results of the server's own health checks (disk, DNS, blocklists, queue),
-- replaced section by section on every run. domain is NULL for server-wide
-- checks. user_message is set for problems every mailbox user should see.
CREATE TABLE health_checks (
    id            text PRIMARY KEY,
    section       text NOT NULL,
    domain        text,
    status        text NOT NULL,          -- ok | note | warn | fail
    title         text NOT NULL,
    detail        text NOT NULL DEFAULT '',
    user_message  text,
    position      int  NOT NULL DEFAULT 0,
    checked_at    timestamptz NOT NULL DEFAULT now()
);

-- Disk use over time, for "full in about N days".
CREATE TABLE disk_samples (
    at           timestamptz NOT NULL DEFAULT now(),
    path         text NOT NULL,
    used_bytes   bigint NOT NULL,
    total_bytes  bigint NOT NULL,
    PRIMARY KEY (path, at)
);

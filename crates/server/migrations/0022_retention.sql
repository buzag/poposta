-- Message retention: mail is kept at least this many days after it was sent
-- or received, even in Trash. 0 = it may be deleted at once.
CREATE TABLE retention_global (
    id         BOOLEAN PRIMARY KEY DEFAULT true CHECK (id),
    min_days   INTEGER NOT NULL DEFAULT 180 CHECK (min_days BETWEEN 0 AND 36500),
    updated_by UUID,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
INSERT INTO retention_global (id) VALUES (true);

-- A mailbox's own rule; NULL = it follows the server-wide one.
ALTER TABLE inboxes ADD COLUMN retention_days INTEGER CHECK (retention_days IS NULL OR retention_days BETWEEN 0 AND 36500);

-- When a message went to Trash or Spam (Trash is emptied 30 days later).
-- Mail already there starts counting now.
ALTER TABLE mail_index ADD COLUMN trashed_at TIMESTAMPTZ;
UPDATE mail_index SET trashed_at = now() WHERE in_trash OR in_spam;
CREATE INDEX mail_index_trashed ON mail_index (trashed_at) WHERE trashed_at IS NOT NULL;

-- DMARC and TLS report mails go to Trash once read (they stay there for 30
-- days, and as long as the retention rule says). A domain set by hand keeps its choice.
ALTER TABLE report_settings ALTER COLUMN after_read SET DEFAULT 'delete';

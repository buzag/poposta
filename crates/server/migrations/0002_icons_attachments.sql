-- Mailbox icons (small data URLs, cropped client-side) and draft attachments.
ALTER TABLE inboxes ADD COLUMN icon text;
ALTER TABLE drafts ADD COLUMN attachments jsonb NOT NULL DEFAULT '[]';

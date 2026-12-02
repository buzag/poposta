-- A bot belongs to exactly one mailbox (a mailbox can have many bots).
ALTER TABLE bots ADD COLUMN inbox_id uuid REFERENCES inboxes(id) ON DELETE CASCADE;
UPDATE bots b SET inbox_id = (SELECT m.inbox_id FROM memberships m WHERE m.principal_id = b.id ORDER BY m.inbox_id LIMIT 1);
-- Bots that were in several mailboxes keep only the one picked above.
DELETE FROM memberships m USING bots b WHERE m.principal_id = b.id AND m.inbox_id <> b.inbox_id;
-- Bots without a mailbox can't be reached from the admin pages any more.
DELETE FROM users WHERE id IN (SELECT id FROM bots WHERE inbox_id IS NULL);
ALTER TABLE bots ALTER COLUMN inbox_id SET NOT NULL;
CREATE INDEX bots_inbox ON bots (inbox_id);
-- expires_at now belongs to the key: both are made together and neither
-- can be changed afterwards (a new key comes with a new expiry).

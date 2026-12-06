-- Bots and API keys: a bot is no longer tied to the mailbox it was made in.
-- It has a role in every mailbox (all_mailboxes_role) and/or in chosen ones
-- (memberships, which win), plus admin permissions (admin_scopes).
ALTER TABLE bots ADD COLUMN all_mailboxes_role text;
ALTER TABLE bots ADD COLUMN admin_scopes text[] NOT NULL DEFAULT '{}';
ALTER TABLE bots DROP COLUMN inbox_id;

-- Admin keys become bots with full admin rights, named after the key; the
-- keys keep working. They keep the mailboxes their admin was a member of
-- (a bot is at most a User there).
INSERT INTO users (id, oidc_issuer, oidc_subject, email, name, kind)
SELECT k.id, 'poposta:bot', k.id::text, 'bot-' || replace(k.id::text, '-', '') || '@bots.poposta.invalid', k.name, 'bot'
FROM admin_keys k;

INSERT INTO bots (id, created_by, created_at, expires_at, key_hash, key_prefix, key_created_at, key_created_by, last_used_at, admin_scopes)
SELECT k.id, COALESCE(k.created_by, k.user_id), k.created_at, k.expires_at, k.key_hash, k.key_prefix, k.created_at,
       COALESCE(k.created_by, k.user_id), k.last_used_at, '{admin}'
FROM admin_keys k;

INSERT INTO memberships (principal_id, inbox_id, role)
SELECT k.id, m.inbox_id, CASE WHEN m.role = 'manager' THEN 'user' ELSE m.role END
FROM admin_keys k JOIN memberships m ON m.principal_id = k.user_id
ON CONFLICT DO NOTHING;

DROP TABLE admin_keys;

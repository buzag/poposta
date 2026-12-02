-- The "agent" role is now called "user"; "drafter" (drafts only, no send)
-- is new and needs no data change.
UPDATE memberships SET role = 'user' WHERE role = 'agent';
UPDATE invites SET role = 'user' WHERE role = 'agent';

-- Bots are users without a sign-in: they hold memberships, write drafts and
-- appear in the audit log like people, and reach the API with one key.
ALTER TABLE users ADD COLUMN kind text NOT NULL DEFAULT 'person';

CREATE TABLE bots (
    id              uuid PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    created_by      uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at      timestamptz NOT NULL DEFAULT now(),
    -- NULL: never expires. After this the key stops working.
    expires_at      timestamptz,
    -- One key per bot: sha256 of the key, and its first characters for display.
    key_hash        text UNIQUE,
    key_prefix      text,
    key_created_at  timestamptz,
    key_created_by  uuid REFERENCES users(id) ON DELETE SET NULL,
    last_used_at    timestamptz
);

-- Admin keys: API and MCP access that acts as the PoPosta admin who owns the
-- key ("Authorization: Bearer ppa_…"). Stored only as sha256 hashes. A key
-- stops working when its owner loses admin rights, expires or is revoked.
CREATE TABLE admin_keys (
    id            uuid PRIMARY KEY,
    user_id       uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name          text NOT NULL,
    key_hash      text NOT NULL UNIQUE,
    key_prefix    text NOT NULL,
    created_by    uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at    timestamptz NOT NULL DEFAULT now(),
    expires_at    timestamptz,
    last_used_at  timestamptz
);
CREATE INDEX admin_keys_user ON admin_keys (user_id);

-- One-time browser sign-in links, so an admin who works through MCP can open
-- the web app (for example to finish the sign-in provider test).
CREATE TABLE login_links (
    token_hash  text PRIMARY KEY,
    user_id     uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    return_to   text NOT NULL DEFAULT '/',
    expires_at  timestamptz NOT NULL
);

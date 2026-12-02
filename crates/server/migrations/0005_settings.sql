-- Settings edited in the admin UI (sign-in provider for now). Keys starting
-- with "pending." hold values that are waiting for a successful test sign-in.
CREATE TABLE settings (
    key         text PRIMARY KEY,
    value       text NOT NULL,
    updated_by  uuid REFERENCES users(id) ON DELETE SET NULL,
    updated_at  timestamptz NOT NULL DEFAULT now()
);

-- "login" for normal sign-in, "test" for trying new provider settings.
ALTER TABLE login_states ADD COLUMN purpose text NOT NULL DEFAULT 'login';

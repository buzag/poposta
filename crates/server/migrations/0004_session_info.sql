-- Session details for the admin's "Active sessions" list.
ALTER TABLE sessions
    ADD COLUMN user_agent   text,
    ADD COLUMN ip           text,
    ADD COLUMN last_seen_at timestamptz NOT NULL DEFAULT now();

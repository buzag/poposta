-- One signature per mailbox, plus at most one custom signature per user and mailbox.
ALTER TABLE inboxes ADD COLUMN signature text NOT NULL DEFAULT '';
UPDATE inboxes i SET signature = s.body_html
  FROM (SELECT DISTINCT ON (inbox_id) inbox_id, body_html FROM signatures ORDER BY inbox_id, updated_at, name) s
 WHERE s.inbox_id = i.id;
CREATE TABLE user_signatures (
    user_id     uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    inbox_id    uuid NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    use_custom  boolean NOT NULL DEFAULT false,
    body        text NOT NULL DEFAULT '',
    updated_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, inbox_id)
);
ALTER TABLE drafts DROP COLUMN signature_id;
DROP TABLE signature_choices;
DROP TABLE signatures;

-- Every sending address has its own display name (NULL = the mailbox's name).
ALTER TABLE inbox_aliases ADD COLUMN display_name text;

-- Where a user lands after signing in, e.g. /i/hello/label/<id>.
ALTER TABLE users ADD COLUMN start_path text;

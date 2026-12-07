-- Email templates (canned replies). A template belongs to a mailbox: with
-- owner_id NULL it is a team template everyone in the mailbox sees, otherwise
-- it is personal and only its owner sees it.
CREATE TABLE templates (
    id          uuid PRIMARY KEY,
    inbox_id    uuid NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    owner_id    uuid REFERENCES users(id) ON DELETE CASCADE,
    name        text NOT NULL,
    subject     text NOT NULL DEFAULT '',
    body        text NOT NULL DEFAULT '',
    created_by  uuid REFERENCES users(id) ON DELETE SET NULL,
    updated_by  uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now()
);
-- Names are unique per mailbox among the team templates, and per person
-- among their own (a personal template may share a team template's name).
CREATE UNIQUE INDEX templates_team_name ON templates (inbox_id, lower(name)) WHERE owner_id IS NULL;
CREATE UNIQUE INDEX templates_personal_name ON templates (inbox_id, owner_id, lower(name)) WHERE owner_id IS NOT NULL;

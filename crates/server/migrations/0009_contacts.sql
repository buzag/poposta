-- Address book: one per mailbox, shared by its team. Recipients of mail sent
-- from the mailbox are added on their own ("auto"); people can add, rename
-- and delete entries by hand. Emails are stored lowercase.
CREATE TABLE contacts (
    id          uuid PRIMARY KEY,
    inbox_id    uuid NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    email       text NOT NULL,
    name        text NOT NULL DEFAULT '',
    auto        boolean NOT NULL DEFAULT true,
    use_count   integer NOT NULL DEFAULT 0,
    last_used   timestamptz,
    created_at  timestamptz NOT NULL DEFAULT now(),
    UNIQUE (inbox_id, email)
);

-- Start from the mail already sent.
INSERT INTO contacts (id, inbox_id, email, name, use_count, last_used)
SELECT gen_random_uuid(), m.inbox_id, lower(a->>'email'), COALESCE(max(NULLIF(a->>'name', '')), ''), count(*), max(m.received_at)
FROM mail_index m
JOIN inboxes i ON i.id = m.inbox_id
CROSS JOIN LATERAL jsonb_array_elements(m.to_json || m.cc_json) a
WHERE m.is_sent AND NOT m.is_draft
  AND COALESCE(a->>'email', '') LIKE '%_@_%'
  AND lower(a->>'email') <> lower(i.address)
GROUP BY m.inbox_id, lower(a->>'email')
ON CONFLICT DO NOTHING;

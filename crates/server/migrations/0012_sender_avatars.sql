-- Sender verification from our MTA's Authentication-Results header:
-- 'pass:<dmarc policy>' (none / quarantine / reject), 'fail' or 'none'.
ALTER TABLE mail_index ADD COLUMN auth text;

-- Public pictures of outside senders, fetched by the server (never by the
-- reader's browser): BIMI brand logos ('b.<domain>') and Gravatar
-- ('g.<sha256 of the address>'). image IS NULL means "looked, none".
CREATE TABLE sender_avatars (
    key         text PRIMARY KEY,
    mime        text,
    image       bytea,
    checked_at  timestamptz NOT NULL DEFAULT now()
);

-- DMARC aggregate and TLS-RPT reports, read from the report mails that
-- arrive in a mailbox (Server health → Reports).
CREATE TABLE mail_reports (
    id          BIGSERIAL PRIMARY KEY,
    kind        TEXT NOT NULL CHECK (kind IN ('dmarc', 'tlsrpt')),
    -- The domain the report is about (policy domain).
    domain      TEXT NOT NULL,
    org         TEXT NOT NULL,
    report_id   TEXT NOT NULL,
    begins      TIMESTAMPTZ NOT NULL,
    ends        TIMESTAMPTZ NOT NULL,
    -- DMARC: messages and those that failed DMARC; TLS: sessions and failed ones.
    total       BIGINT NOT NULL DEFAULT 0,
    failed      BIGINT NOT NULL DEFAULT 0,
    -- DMARC: policy and rows per source; TLS: policies with failure details.
    details     JSONB NOT NULL DEFAULT '{}',
    inbox_id    UUID REFERENCES inboxes(id) ON DELETE SET NULL,
    email_id    TEXT,
    received_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (kind, org, report_id)
);
CREATE INDEX mail_reports_domain ON mail_reports (domain, ends DESC);

-- Each report mail is read once; a mail that couldn't be read keeps its error
-- and stays where it is.
CREATE TABLE report_mails (
    inbox_id     UUID NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    email_id     TEXT NOT NULL,
    processed_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    error        TEXT,
    PRIMARY KEY (inbox_id, email_id)
);

-- What happens to a report mail once read, per mail domain: archive
-- (default) or delete (moved to Trash).
CREATE TABLE report_settings (
    domain     TEXT PRIMARY KEY,
    after_read TEXT NOT NULL DEFAULT 'archive' CHECK (after_read IN ('archive', 'delete')),
    updated_by UUID,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Report mails indexed before this existed were counted as automatic mail.
UPDATE mail_index SET kind = 'report'
 WHERE NOT is_sent AND NOT is_draft
   AND lower(subject) LIKE 'report domain:%' AND lower(subject) LIKE '%submitter:%';

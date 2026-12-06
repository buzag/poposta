-- Web Push notifications for the installed app (PWA) and browsers.
CREATE TABLE push_subscriptions (
    id            uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id       uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    endpoint      text NOT NULL UNIQUE,
    p256dh        text NOT NULL,
    auth          text NOT NULL,
    device        text NOT NULL DEFAULT '',
    created_at    timestamptz NOT NULL DEFAULT now(),
    last_sent_at  timestamptz,
    last_error    text
);
CREATE INDEX push_subscriptions_user ON push_subscriptions (user_id);

-- What a person wants to hear about, per mailbox. No row: the defaults.
CREATE TABLE notify_prefs (
    user_id          uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    inbox_id         uuid NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    mode             text NOT NULL DEFAULT 'all',      -- all | new | mine | off
    people_only      boolean NOT NULL DEFAULT true,    -- skip newsletters, notifications, bounces
    work_hours_only  boolean NOT NULL DEFAULT false,
    PRIMARY KEY (user_id, inbox_id)
);

CREATE TABLE notify_user (
    user_id       uuid PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    show_preview  boolean NOT NULL DEFAULT true          -- sender and subject on the lock screen
);

-- Automatic backups of the whole Postgres server (PoPosta and, when it keeps
-- its data there, Stalwart) to an S3-compatible server.
CREATE TABLE backup_settings (
    id           boolean PRIMARY KEY DEFAULT true CHECK (id),
    enabled      boolean NOT NULL DEFAULT false,
    endpoint     text NOT NULL,
    region       text NOT NULL DEFAULT 'us-east-1',
    bucket       text NOT NULL,
    prefix       text NOT NULL DEFAULT 'poposta/',
    access_key   text NOT NULL,
    secret_key   text NOT NULL,
    path_style   boolean NOT NULL DEFAULT true,
    time_minute  int NOT NULL DEFAULT 180,               -- 03:00
    timezone     text NOT NULL DEFAULT 'Europe/Budapest',
    keep_last    int NOT NULL DEFAULT 14,
    updated_by   uuid REFERENCES users(id) ON DELETE SET NULL,
    updated_at   timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE backup_runs (
    id           bigserial PRIMARY KEY,
    started_at   timestamptz NOT NULL DEFAULT now(),
    finished_at  timestamptz,
    trigger      text NOT NULL,                          -- schedule | manual
    status       text NOT NULL DEFAULT 'running',        -- running | ok | failed
    location     text,
    size_bytes   bigint,
    databases    text[] NOT NULL DEFAULT '{}',
    error        text,
    started_by   uuid REFERENCES users(id) ON DELETE SET NULL
);
CREATE INDEX backup_runs_started ON backup_runs (started_at DESC);

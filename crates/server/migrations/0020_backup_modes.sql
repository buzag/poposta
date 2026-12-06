-- Backup modes: "incremental" (a small daily database file, each mail file
-- uploaded once), "copies" (a full copy each time, the newest N kept) and
-- "single" (one full copy, overwritten; history is the S3 server's job).
ALTER TABLE backup_settings
    ADD COLUMN mode text NOT NULL DEFAULT 'incremental' CHECK (mode IN ('incremental', 'copies', 'single'));
ALTER TABLE backup_runs
    ADD COLUMN mode text NOT NULL DEFAULT 'copies',
    ADD COLUMN note text;

-- Working hours: one server-wide setting that every mailbox follows unless
-- it has its own (a work_hours row), hours per day of the week, and a note
-- per extra day ("Christmas Eve", "Saturday worked for 24 Dec").

-- Hours per weekday: 14 numbers, start and end minute for Monday … Sunday.
ALTER TABLE work_hours ADD COLUMN hours int[];
UPDATE work_hours SET hours = ARRAY[start_minute, end_minute, start_minute, end_minute, start_minute, end_minute,
    start_minute, end_minute, start_minute, end_minute, start_minute, end_minute, start_minute, end_minute];
ALTER TABLE work_hours ALTER COLUMN hours SET NOT NULL;
ALTER TABLE work_hours DROP COLUMN start_minute, DROP COLUMN end_minute;
-- Notes for extra days off and extra working days: {"2026-12-24": "Christmas Eve"}.
ALTER TABLE work_hours ADD COLUMN day_notes jsonb NOT NULL DEFAULT '{}';

-- The server-wide setting: at most one row.
CREATE TABLE work_hours_global (
    id               boolean PRIMARY KEY DEFAULT true CHECK (id),
    timezone         text NOT NULL,
    days             int[] NOT NULL,
    hours            int[] NOT NULL,
    holiday_country  text,
    extra_days_off   date[] NOT NULL DEFAULT '{}',
    extra_work_days  date[] NOT NULL DEFAULT '{}',
    day_notes        jsonb NOT NULL DEFAULT '{}',
    updated_by       uuid REFERENCES users(id) ON DELETE SET NULL,
    updated_at       timestamptz NOT NULL DEFAULT now()
);

-- Start the server-wide setting from the most recently changed mailbox, and
-- let mailboxes with exactly the same setting follow it.
INSERT INTO work_hours_global (timezone, days, hours, holiday_country, extra_days_off, extra_work_days, day_notes, updated_by, updated_at)
SELECT timezone, days, hours, holiday_country, extra_days_off, extra_work_days, day_notes, updated_by, updated_at
FROM work_hours ORDER BY updated_at DESC LIMIT 1;

DELETE FROM work_hours w USING work_hours_global g
WHERE w.timezone = g.timezone AND w.days = g.days AND w.hours = g.hours
  AND w.holiday_country IS NOT DISTINCT FROM g.holiday_country
  AND w.extra_days_off = g.extra_days_off AND w.extra_work_days = g.extra_work_days;

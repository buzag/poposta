-- Working hours per mailbox, so response times can leave out nights,
-- weekends and public holidays. No row: not set (wall-clock time only).
CREATE TABLE work_hours (
    inbox_id         uuid PRIMARY KEY REFERENCES inboxes(id) ON DELETE CASCADE,
    timezone         text NOT NULL,                       -- IANA name, e.g. Europe/Budapest
    days             int[] NOT NULL DEFAULT '{1,2,3,4,5}',  -- 1 = Monday … 7 = Sunday
    start_minute     int NOT NULL DEFAULT 540,             -- 09:00
    end_minute       int NOT NULL DEFAULT 1020,            -- 17:00 (up to 1440)
    holiday_country  text,                                 -- ISO 3166-1 alpha-2, e.g. HU
    extra_days_off   date[] NOT NULL DEFAULT '{}',         -- company holidays, bridge days
    extra_work_days  date[] NOT NULL DEFAULT '{}',         -- e.g. a Saturday that is a working day
    updated_by       uuid REFERENCES users(id) ON DELETE SET NULL,
    updated_at       timestamptz NOT NULL DEFAULT now()
);

-- National public holidays, fetched once per country and year from Nager.Date.
CREATE TABLE public_holidays (
    country  text NOT NULL,
    day      date NOT NULL,
    name     text NOT NULL,
    PRIMARY KEY (country, day)
);
CREATE TABLE public_holiday_years (
    country     text NOT NULL,
    year        int  NOT NULL,
    fetched_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (country, year)
);

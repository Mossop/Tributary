-- Calendar events for the agenda, replaced on each successful fetch of their
-- source. Timed events have `start_time` and `end_time` (epoch
-- milliseconds); all-day events have `start_date` and `end_date`
-- (`YYYY-MM-DD`, the end exclusive).
CREATE TABLE agenda_events (
    source_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    title TEXT NOT NULL,
    url TEXT NOT NULL,
    link TEXT,
    color TEXT,
    ical_uid TEXT,
    response TEXT NOT NULL,
    all_day BOOLEAN NOT NULL,
    start_time INTEGER,
    end_time INTEGER,
    start_date TEXT,
    end_date TEXT,
    PRIMARY KEY (source_id, event_id)
);

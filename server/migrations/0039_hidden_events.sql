-- Events the user hid from the agenda, by iCalendar UID, so a hide covers
-- every occurrence of a recurring event and its copies in other calendars,
-- in every context. Each belongs to the source it was hidden from and goes
-- with it. `title` is the event's when hidden. `series_id` is the source's
-- id for the recurring event (NULL for a one-off event, which has `ends`
-- instead: when it's over, in epoch milliseconds, a day after an all-day
-- event ends).
-- `checked` is when the source was last asked whether the series has
-- ended, and `hidden_at` when it was hidden, both epoch milliseconds.
CREATE TABLE hidden_events (
    ical_uid TEXT PRIMARY KEY NOT NULL,
    source_id TEXT NOT NULL REFERENCES sources (id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    series_id TEXT,
    ends INTEGER,
    checked INTEGER,
    hidden_at INTEGER NOT NULL
);
CREATE INDEX hidden_events_source ON hidden_events (source_id);

-- The source's id for the recurring event an occurrence belongs to.
ALTER TABLE agenda_events ADD COLUMN series_id TEXT;

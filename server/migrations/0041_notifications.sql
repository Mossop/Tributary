-- Whether to notify the user of what the source brings.
ALTER TABLE sources ADD COLUMN notify BOOLEAN NOT NULL DEFAULT FALSE;
-- Whether the source's next successful store notifies of nothing, as what it
-- brings isn't news: set when the source is saved, and cleared by that store.
ALTER TABLE sources ADD COLUMN notify_quiet BOOLEAN NOT NULL DEFAULT TRUE;

-- The status the user was last told a job has, or would have been if its
-- source notified; NULL if none yet.
ALTER TABLE jobs ADD COLUMN notified_status TEXT;
UPDATE jobs SET notified_status = status;

-- What to notify the user of, until a browser claims it.
CREATE TABLE notifications (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    -- Epoch milliseconds.
    created INTEGER NOT NULL,
    -- 'item', 'group' or 'job'.
    kind TEXT NOT NULL,
    source_id TEXT NOT NULL REFERENCES sources (id) ON DELETE CASCADE,
    -- The item's or job's id. For a group, one of its items, as a regroup can
    -- replace the group with another.
    thing_id TEXT NOT NULL,
    -- The group's context; NULL for items and jobs.
    context_id TEXT REFERENCES contexts (id) ON UPDATE CASCADE ON DELETE CASCADE
);

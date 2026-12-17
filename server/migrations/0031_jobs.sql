-- Jobs the user is waiting on, upserted on each successful fetch of their
-- source and deleted when it stops returning them. `started` and `finished`
-- are epoch milliseconds; `finished` is NULL while in progress. `hidden`,
-- `snoozed_until` and `snoozed_status` (the status a job was snoozed in,
-- until it changes) are the user's.
CREATE TABLE jobs (
    source_id TEXT NOT NULL,
    job_id TEXT NOT NULL,
    name TEXT NOT NULL,
    url TEXT NOT NULL,
    status TEXT NOT NULL,
    started INTEGER NOT NULL,
    finished INTEGER,
    refs TEXT NOT NULL,
    hidden INTEGER NOT NULL DEFAULT 0,
    snoozed_until INTEGER,
    snoozed_status TEXT,
    PRIMARY KEY (source_id, job_id)
);

-- What's stored for a source goes when the source does, and can't be stored
-- for one that doesn't exist (e.g. by a fetch that finished after its source
-- was deleted). SQLite can't add a foreign key to a table, so each table is
-- rebuilt; rows for sources that no longer exist are left out. Groups and
-- manual links left without their items go at the next regroup, which
-- happens on startup. Rows in `sources` must be updated in place from now on,
-- never replaced, or the cascade deletes everything stored for them.

CREATE TABLE items_new (
    source_id TEXT NOT NULL REFERENCES sources (id) ON DELETE CASCADE,
    item_id TEXT NOT NULL,
    title TEXT NOT NULL,
    url TEXT NOT NULL,
    icon TEXT,
    description TEXT,
    modified INTEGER NOT NULL,
    actions TEXT NOT NULL DEFAULT '[]',
    kind TEXT NOT NULL DEFAULT 'task',
    refs TEXT NOT NULL DEFAULT '[]',
    link TEXT,
    due_is_default BOOLEAN NOT NULL DEFAULT FALSE,
    context TEXT,
    title_original TEXT,
    title_summarizable INTEGER NOT NULL DEFAULT 0,
    description_original TEXT,
    description_summarizable INTEGER NOT NULL DEFAULT 0,
    editable_description TEXT,
    due TEXT,
    scheduled TEXT,
    links_text TEXT,
    PRIMARY KEY (source_id, item_id)
);

INSERT INTO items_new
    (source_id, item_id, title, url, icon, description, modified, actions, kind, refs, link,
     due_is_default, context, title_original, title_summarizable, description_original,
     description_summarizable, editable_description, due, scheduled, links_text)
SELECT source_id, item_id, title, url, icon, description, modified, actions, kind, refs, link,
       due_is_default, context, title_original, title_summarizable, description_original,
       description_summarizable, editable_description, due, scheduled, links_text
FROM items
WHERE source_id IN (SELECT id FROM sources);

DROP TABLE items;
ALTER TABLE items_new RENAME TO items;

CREATE TABLE agenda_events_new (
    source_id TEXT NOT NULL REFERENCES sources (id) ON DELETE CASCADE,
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
    conference_url TEXT,
    refs TEXT NOT NULL DEFAULT '[]',
    recurring INTEGER NOT NULL DEFAULT 0,
    links_text TEXT,
    attachments TEXT NOT NULL DEFAULT '{}',
    PRIMARY KEY (source_id, event_id)
);

INSERT INTO agenda_events_new
    (source_id, event_id, title, url, link, color, ical_uid, response, all_day, start_time,
     end_time, start_date, end_date, conference_url, refs, recurring, links_text, attachments)
SELECT source_id, event_id, title, url, link, color, ical_uid, response, all_day, start_time,
       end_time, start_date, end_date, conference_url, refs, recurring, links_text, attachments
FROM agenda_events
WHERE source_id IN (SELECT id FROM sources);

DROP TABLE agenda_events;
ALTER TABLE agenda_events_new RENAME TO agenda_events;

CREATE TABLE jobs_new (
    source_id TEXT NOT NULL REFERENCES sources (id) ON DELETE CASCADE,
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

INSERT INTO jobs_new
    (source_id, job_id, name, url, status, started, finished, refs, hidden, snoozed_until,
     snoozed_status)
SELECT source_id, job_id, name, url, status, started, finished, refs, hidden, snoozed_until,
       snoozed_status
FROM jobs
WHERE source_id IN (SELECT id FROM sources);

DROP TABLE jobs;
ALTER TABLE jobs_new RENAME TO jobs;

CREATE TABLE source_status_new (
    source_id TEXT PRIMARY KEY NOT NULL REFERENCES sources (id) ON DELETE CASCADE,
    last_attempt INTEGER,
    last_success INTEGER,
    last_error TEXT
);

INSERT INTO source_status_new (source_id, last_attempt, last_success, last_error)
SELECT source_id, last_attempt, last_success, last_error
FROM source_status
WHERE source_id IN (SELECT id FROM sources);

DROP TABLE source_status;
ALTER TABLE source_status_new RENAME TO source_status;

CREATE TABLE link_labels_new (
    owner TEXT NOT NULL,
    source_id TEXT NOT NULL REFERENCES sources (id) ON DELETE CASCADE,
    owner_id TEXT NOT NULL,
    ref_source TEXT NOT NULL,
    ref_id TEXT NOT NULL,
    label TEXT NOT NULL,
    PRIMARY KEY (owner, source_id, owner_id, ref_source, ref_id)
);

INSERT INTO link_labels_new (owner, source_id, owner_id, ref_source, ref_id, label)
SELECT owner, source_id, owner_id, ref_source, ref_id, label
FROM link_labels
WHERE source_id IN (SELECT id FROM sources);

DROP TABLE link_labels;
ALTER TABLE link_labels_new RENAME TO link_labels;

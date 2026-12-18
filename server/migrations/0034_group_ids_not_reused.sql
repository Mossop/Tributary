-- A group's id is never used again once the group is gone: browsers hold ids
-- (an open drawer, a click as a fetch lands), and a reused one would change a
-- different group. Without AUTOINCREMENT SQLite hands out the highest deleted
-- id again, so `groups` is rebuilt with it, keeping every row and id;
-- inserting them sets the table's sequence to the highest.
--
-- Migrations run with foreign keys on, and dropping `groups` would delete
-- every membership through the cascade, so the memberships are copied aside
-- and `group_members` is rebuilt after it.

CREATE TABLE group_members_copy AS SELECT * FROM group_members;
DROP TABLE group_members;

CREATE TABLE groups_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    snoozed_until INTEGER,
    snoozed_forever INTEGER NOT NULL DEFAULT 0,
    title TEXT,
    summary TEXT,
    due_override TEXT,
    scheduled_override TEXT
);

INSERT INTO groups_new
    (id, snoozed_until, snoozed_forever, title, summary, due_override, scheduled_override)
SELECT id, snoozed_until, snoozed_forever, title, summary, due_override, scheduled_override
FROM groups;

DROP TABLE groups;
ALTER TABLE groups_new RENAME TO groups;

CREATE TABLE group_members (
    context_id TEXT NOT NULL REFERENCES contexts (id) ON UPDATE CASCADE ON DELETE CASCADE,
    url TEXT NOT NULL,
    group_id INTEGER NOT NULL REFERENCES groups (id) ON DELETE CASCADE,
    due_overridden INTEGER NOT NULL DEFAULT 0,
    scheduled_overridden INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (context_id, url)
);

INSERT INTO group_members (context_id, url, group_id, due_overridden, scheduled_overridden)
SELECT context_id, url, group_id, due_overridden, scheduled_overridden
FROM group_members_copy;

DROP TABLE group_members_copy;
CREATE INDEX group_members_group ON group_members (group_id);

-- Items that share references are grouped, and the user's state (snooze, due
-- override, queue) is kept per group rather than per item. Groups are
-- reassigned after every fetch (see `groups::regroup`), keeping existing ones
-- where they can. The old per item state is dropped rather than migrated.
DROP TABLE item_state;

CREATE TABLE groups (
    id INTEGER PRIMARY KEY,
    snoozed_until INTEGER,
    snoozed_forever INTEGER NOT NULL DEFAULT 0,
    due_override INTEGER,
    queued_for INTEGER
);

-- Which group each item, identified by its URL, is in.
CREATE TABLE group_members (
    url TEXT PRIMARY KEY NOT NULL,
    group_id INTEGER NOT NULL REFERENCES groups (id) ON DELETE CASCADE
);

CREATE INDEX group_members_group ON group_members (group_id);

-- Dates belong to items rather than groups: the dates the user gave each
-- item, by its URL, so they're the same in every context it's in. They're
-- only for what an item's sources can't hold themselves.
CREATE TABLE item_dates (
    url TEXT PRIMARY KEY NOT NULL,
    due TEXT,
    -- Whether the user said the item has no due date, so its source's
    -- default isn't given to it.
    due_cleared BOOLEAN NOT NULL DEFAULT FALSE,
    scheduled TEXT
);

-- Members marked overridden take their group's override, 1970-01-01 being
-- the user saying there's no date. A fetch that changed a member's own date,
-- or removed it, unmarked it, but its group still showed the override: where no
-- member is marked, those without a date from any source take it, so it isn't
-- lost. Where an item's groups in several contexts disagree the earliest date
-- wins, and no date only counts if none gave one.
INSERT INTO item_dates (url, due, due_cleared, scheduled)
SELECT url, due, due IS NULL AND cleared, scheduled
FROM (
    SELECT m.url,
           MIN(CASE WHEN m.due_overridden
                      OR (NOT g.due_marked
                          AND m.url NOT IN (SELECT url FROM items WHERE due IS NOT NULL))
                    THEN NULLIF(g.due_override, '1970-01-01') END) AS due,
           MAX(m.due_overridden AND g.due_override IS '1970-01-01') AS cleared,
           MIN(CASE WHEN m.scheduled_overridden
                      OR (NOT g.scheduled_marked
                          AND m.url NOT IN (SELECT url FROM items WHERE scheduled IS NOT NULL))
                    THEN NULLIF(g.scheduled_override, '1970-01-01') END) AS scheduled
    FROM group_members m
    JOIN (
        SELECT groups.id, due_override, scheduled_override,
               MAX(due_overridden) AS due_marked, MAX(scheduled_overridden) AS scheduled_marked
        FROM groups JOIN group_members ON group_id = groups.id
        GROUP BY groups.id
    ) g ON g.id = m.group_id
    GROUP BY m.url
)
WHERE due IS NOT NULL OR cleared OR scheduled IS NOT NULL;

-- Dropped in place: rebuilding `groups` would delete every membership
-- through the foreign key's cascade.
ALTER TABLE groups DROP COLUMN due_override;
ALTER TABLE groups DROP COLUMN scheduled_override;
ALTER TABLE group_members DROP COLUMN due_overridden;
ALTER TABLE group_members DROP COLUMN scheduled_overridden;

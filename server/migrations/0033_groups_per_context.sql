-- Items are grouped within each context only, so membership and manual links
-- are per context: an item URL in sources of two contexts is in two groups,
-- each with its own state. An item's context is its source's.
--
-- A group whose items were in several contexts is split: the part in the
-- first context (by id) keeps it and each other part gets a new group with a
-- copy of its state and members' marks. Split groups' generated summaries are
-- dropped, to be generated again for each part. Manual links between items of
-- different contexts are dropped. Members without items are left out; their
-- groups go at the next regroup, which happens on startup.

-- Each group's parts, one per context with one of its items, and the group
-- each part goes in.
CREATE TABLE group_parts AS
SELECT group_id, context_id,
       CASE WHEN first THEN group_id
            ELSE (SELECT COALESCE(MAX(id), 0) FROM groups)
                 + ROW_NUMBER() OVER (PARTITION BY first ORDER BY group_id, context_id)
       END AS new_id
FROM (
    SELECT group_id, context_id,
           context_id = MIN(context_id) OVER (PARTITION BY group_id) AS first
    FROM (
        SELECT DISTINCT m.group_id, s.context_id
        FROM group_members m
        JOIN items i ON i.url = m.url
        JOIN sources s ON s.id = i.source_id
    )
);

UPDATE groups SET summary = NULL
WHERE id IN (SELECT group_id FROM group_parts WHERE new_id != group_id);

INSERT INTO groups
    (id, snoozed_until, snoozed_forever, due_override, scheduled_override, title)
SELECT p.new_id, g.snoozed_until, g.snoozed_forever, g.due_override, g.scheduled_override,
       g.title
FROM group_parts p JOIN groups g ON g.id = p.group_id
WHERE p.new_id != p.group_id;

CREATE TABLE group_members_new (
    context_id TEXT NOT NULL REFERENCES contexts (id) ON UPDATE CASCADE ON DELETE CASCADE,
    url TEXT NOT NULL,
    group_id INTEGER NOT NULL REFERENCES groups (id) ON DELETE CASCADE,
    due_overridden INTEGER NOT NULL DEFAULT 0,
    scheduled_overridden INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (context_id, url)
);

INSERT INTO group_members_new
    (context_id, url, group_id, due_overridden, scheduled_overridden)
SELECT DISTINCT s.context_id, m.url, p.new_id, m.due_overridden, m.scheduled_overridden
FROM group_members m
JOIN items i ON i.url = m.url
JOIN sources s ON s.id = i.source_id
JOIN group_parts p ON p.group_id = m.group_id AND p.context_id = s.context_id;

DROP TABLE group_members;
ALTER TABLE group_members_new RENAME TO group_members;
CREATE INDEX group_members_group ON group_members (group_id);

DROP TABLE group_parts;

-- Pairs of item URLs (`a` < `b`) the user grouped by hand in a context.
CREATE TABLE manual_links_new (
    context_id TEXT NOT NULL REFERENCES contexts (id) ON UPDATE CASCADE ON DELETE CASCADE,
    a TEXT NOT NULL,
    b TEXT NOT NULL,
    PRIMARY KEY (context_id, a, b)
);

INSERT INTO manual_links_new (context_id, a, b)
SELECT DISTINCT sa.context_id, l.a, l.b
FROM manual_links l
JOIN items ia ON ia.url = l.a
JOIN sources sa ON sa.id = ia.source_id
JOIN items ib ON ib.url = l.b
JOIN sources sb ON sb.id = ib.source_id
WHERE sa.context_id = sb.context_id;

DROP TABLE manual_links;
ALTER TABLE manual_links_new RENAME TO manual_links;
CREATE INDEX manual_links_b ON manual_links (context_id, b);

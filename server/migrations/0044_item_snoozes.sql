-- Snoozes belong to items rather than groups: each snoozed item, by its URL,
-- so it's snoozed in every context it's in. A group is snoozed while all of
-- its items are.
CREATE TABLE item_snoozes (
    url TEXT PRIMARY KEY NOT NULL,
    -- When it ends, in epoch milliseconds. With neither this nor `reply` it's
    -- snoozed forever.
    until INTEGER,
    -- Until a patch's author replies: the latest `author_active` of its
    -- group's items when it was snoozed, in epoch milliseconds. It ends once
    -- one of them is later.
    reply INTEGER
);

-- An item stays snoozed only if its groups in all of its contexts were:
-- until the earliest end, and until a reply only if all of them were, from
-- the latest time.
INSERT INTO item_snoozes (url, until, reply)
SELECT m.url, MIN(g.snoozed_until),
       CASE WHEN COUNT(g.snoozed_reply) = COUNT(*) THEN MAX(g.snoozed_reply) END
FROM group_members m JOIN groups g ON g.id = m.group_id
GROUP BY m.url
HAVING MIN(g.snoozed_forever OR g.snoozed_until IS NOT NULL OR g.snoozed_reply IS NOT NULL);

-- That can leave a group with only some of its items snoozed, which would be
-- hidden again once the others are finished. A group that's awake has none
-- snoozed, so the rest are woken, and those of their groups in other contexts,
-- and so on.
WITH RECURSIVE awake (url) AS (
    SELECT url FROM group_members WHERE url NOT IN (SELECT url FROM item_snoozes)
    UNION
    SELECT others.url
    FROM awake
    JOIN group_members m ON m.url = awake.url
    JOIN group_members others ON others.group_id = m.group_id
)
DELETE FROM item_snoozes WHERE url IN (SELECT url FROM awake);

-- Dropped in place: rebuilding `groups` would delete every membership
-- through the foreign key's cascade.
ALTER TABLE groups DROP COLUMN snoozed_until;
ALTER TABLE groups DROP COLUMN snoozed_forever;
ALTER TABLE groups DROP COLUMN snoozed_reply;

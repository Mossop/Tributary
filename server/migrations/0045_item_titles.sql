-- The user's name for each item, by its URL, so it's the same in every
-- context it's in. A group only has a title of its own while it has several
-- items.
CREATE TABLE item_titles (
    url TEXT PRIMARY KEY NOT NULL,
    title TEXT NOT NULL
);

-- The title of a group of one item becomes the item's name, from the lowest
-- group id where its groups in several contexts disagree (SQLite takes the
-- other columns from the row with the minimum). Not for one in Google Tasks:
-- renaming a task on its own has always renamed it there, so its group's title
-- is left from when the group had more items.
INSERT INTO item_titles (url, title)
SELECT url, title
FROM (
    SELECT m.url, g.title, MIN(g.id)
    FROM group_members m JOIN groups g ON g.id = m.group_id
    WHERE g.title IS NOT NULL
      AND (SELECT COUNT(*) FROM group_members WHERE group_id = g.id) = 1
      AND m.url NOT IN (
          SELECT i.url FROM items i JOIN sources s ON s.id = i.source_id
          WHERE s.type = 'google_tasks'
      )
    GROUP BY m.url
);

UPDATE groups SET title = NULL
WHERE title IS NOT NULL
  AND (SELECT COUNT(*) FROM group_members WHERE group_id = groups.id) = 1;

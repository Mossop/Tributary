-- User state is kept per item URL rather than per source item, so an item
-- that several sources yield (e.g. a bug assigned to the user that also asks
-- them for information) is one item with one state. State for items no
-- longer stored is dropped; where copies disagree, one is kept.
CREATE TABLE item_state_by_url (
    url TEXT PRIMARY KEY NOT NULL,
    snoozed_until INTEGER,
    snoozed_forever INTEGER NOT NULL DEFAULT 0,
    due_override INTEGER,
    queued_for INTEGER
);

INSERT OR IGNORE INTO item_state_by_url
    (url, snoozed_until, snoozed_forever, due_override, queued_for)
SELECT i.url, s.snoozed_until, s.snoozed_forever, s.due_override, s.queued_for
FROM item_state s
JOIN items i ON i.source_id = s.source_id AND i.item_id = s.item_id;

DROP TABLE item_state;
ALTER TABLE item_state_by_url RENAME TO item_state;

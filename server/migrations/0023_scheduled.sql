-- The day the user intends to work on a group replaces the today/tomorrow
-- queue. 0 (the epoch) means it has no scheduled date, whatever its items
-- say. Queued groups aren't carried over: their sources weren't given the
-- day, so they're scheduled again by hand.
ALTER TABLE groups RENAME COLUMN queued_for TO scheduled_override;
UPDATE groups SET scheduled_override = NULL;

-- The day an item is scheduled for, from its source (e.g. a Google task's
-- due date).
ALTER TABLE items ADD COLUMN scheduled INTEGER;

-- Whether a member's due or scheduled date is ignored for its group's,
-- because the user gave the group a date (or cleared it) while the member
-- was in it. Only set while the group has that override.
ALTER TABLE group_members ADD COLUMN due_overridden INTEGER NOT NULL DEFAULT 0;
ALTER TABLE group_members ADD COLUMN scheduled_overridden INTEGER NOT NULL DEFAULT 0;
-- Every member of a group with a due override was being overridden.
UPDATE group_members SET due_overridden = 1
WHERE group_id IN (SELECT id FROM groups WHERE due_override IS NOT NULL);

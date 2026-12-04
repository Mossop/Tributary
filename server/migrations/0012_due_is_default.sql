-- Whether an item's due date is its source's default (for items without one
-- of their own) rather than the item's own.
ALTER TABLE items ADD COLUMN due_is_default BOOLEAN NOT NULL DEFAULT FALSE;

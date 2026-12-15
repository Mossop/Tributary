-- Due and scheduled dates are plain dates, 'YYYY-MM-DD', rather than epoch
-- milliseconds. Stored times become their UTC dates, so the 0 of a group
-- the user said has no date becomes 1970-01-01.
ALTER TABLE items ADD COLUMN due_date TEXT;
UPDATE items SET due_date = date(due / 1000, 'unixepoch');
ALTER TABLE items DROP COLUMN due;
ALTER TABLE items RENAME COLUMN due_date TO due;

ALTER TABLE items ADD COLUMN scheduled_date TEXT;
UPDATE items SET scheduled_date = date(scheduled / 1000, 'unixepoch');
ALTER TABLE items DROP COLUMN scheduled;
ALTER TABLE items RENAME COLUMN scheduled_date TO scheduled;

ALTER TABLE groups ADD COLUMN due_override_date TEXT;
UPDATE groups SET due_override_date = date(due_override / 1000, 'unixepoch');
ALTER TABLE groups DROP COLUMN due_override;
ALTER TABLE groups RENAME COLUMN due_override_date TO due_override;

ALTER TABLE groups ADD COLUMN scheduled_override_date TEXT;
UPDATE groups SET scheduled_override_date = date(scheduled_override / 1000, 'unixepoch');
ALTER TABLE groups DROP COLUMN scheduled_override;
ALTER TABLE groups RENAME COLUMN scheduled_override_date TO scheduled_override;

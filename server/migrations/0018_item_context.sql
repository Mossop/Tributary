-- Why an item is on the dashboard, as a sentence for the model that
-- summarizes groups. Summaries are made again when it changes, as
-- `groups.summary_of` now holds each item's URL and context.
ALTER TABLE items ADD COLUMN context TEXT;

-- A title generated for a group of several items (see `summaries`), and the
-- sorted URLs of the items it was made from as a JSON array, so it's made again
-- when they change.
ALTER TABLE groups ADD COLUMN summary TEXT;
ALTER TABLE groups ADD COLUMN summary_of TEXT;

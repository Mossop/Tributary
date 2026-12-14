-- The source text an item's title and description may be written from by the
-- model (see `summaries`), and whether its source asked for that. `title` and
-- `description` hold what's shown.
ALTER TABLE items ADD COLUMN title_original TEXT;
ALTER TABLE items ADD COLUMN title_summarizable INTEGER NOT NULL DEFAULT 0;
ALTER TABLE items ADD COLUMN description_original TEXT;
ALTER TABLE items ADD COLUMN description_summarizable INTEGER NOT NULL DEFAULT 0;

-- What the model wrote, by a hash of the whole request, so the same request
-- isn't made twice. `text` is NULL if it gave nothing usable. `used` is when
-- it was last asked for, in epoch milliseconds; unused entries are deleted.
CREATE TABLE generated (
    hash TEXT PRIMARY KEY NOT NULL,
    text TEXT,
    used INTEGER NOT NULL
);

-- Summaries are made again whenever their request's hash isn't in
-- `generated`, which covers what this did.
ALTER TABLE groups DROP COLUMN summary_of;

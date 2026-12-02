-- What the dashboard links to instead of an item's URL, which identifies the
-- item, e.g. the URL through Google's account chooser.
ALTER TABLE items ADD COLUMN link TEXT;

-- Where links to link shorteners lead: the first address that isn't
-- another shortener's. `target` is NULL when the shortener didn't redirect.
CREATE TABLE short_links (
    url TEXT PRIMARY KEY NOT NULL,
    target TEXT,
    checked INTEGER NOT NULL
);

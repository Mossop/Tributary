-- The text an item's or event's links were found in, as its source wrote
-- it, from which the model labels links to places it can't name.
ALTER TABLE items ADD COLUMN links_text TEXT;
ALTER TABLE agenda_events ADD COLUMN links_text TEXT;
-- The names and icons of the Drive files attached to an event, as a JSON
-- object by file id: `{"<file id>": {"name": ..., "icon": ...}}`.
ALTER TABLE agenda_events ADD COLUMN attachments TEXT NOT NULL DEFAULT '{}';
-- Labels the model wrote for links in an item's or event's `links_text`.
-- `owner` is `item` or `event`, and `owner_id` its id in the source; the
-- link is a reference (`ref_source`, `ref_id`). Kept apart from `items` and
-- `agenda_events`, whose rows each fetch replaces.
CREATE TABLE link_labels (
    owner TEXT NOT NULL,
    source_id TEXT NOT NULL,
    owner_id TEXT NOT NULL,
    ref_source TEXT NOT NULL,
    ref_id TEXT NOT NULL,
    label TEXT NOT NULL,
    PRIMARY KEY (owner, source_id, owner_id, ref_source, ref_id)
);

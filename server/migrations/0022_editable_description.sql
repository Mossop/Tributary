-- The text a user edits an item's description as, for sources that can
-- change it (e.g. a Google task's notes), which `description` may show
-- differently.
ALTER TABLE items ADD COLUMN editable_description TEXT;

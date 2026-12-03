-- The sections of the items view each context shows collapsed, as a JSON
-- array.
ALTER TABLE contexts ADD COLUMN collapsed_sections TEXT NOT NULL DEFAULT '[]';

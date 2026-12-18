-- What the last successful fetch knowingly left out, and why, for the user
-- to act on (e.g. GitHub results hidden by an organization's single
-- sign-on).
ALTER TABLE source_status ADD COLUMN warning TEXT;

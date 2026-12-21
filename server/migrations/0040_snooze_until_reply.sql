-- When the author of a patch the user is reviewing last acted on it, in
-- epoch milliseconds, for review items whose source says.
ALTER TABLE items ADD COLUMN author_active INTEGER;
-- A group snoozed until a patch's author replies: the latest `author_active`
-- of its items when it was snoozed, in epoch milliseconds. It wakes once one
-- of them is later.
ALTER TABLE groups ADD COLUMN snoozed_reply INTEGER;

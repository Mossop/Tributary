-- What an event links to (its attachments, links in its description and
-- location), as a JSON array of references like items' `refs`.
ALTER TABLE agenda_events ADD COLUMN refs TEXT NOT NULL DEFAULT '[]';

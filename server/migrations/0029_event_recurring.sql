-- Whether an event is an occurrence of a recurring event.
ALTER TABLE agenda_events ADD COLUMN recurring INTEGER NOT NULL DEFAULT 0;

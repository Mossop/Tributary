-- When a browser last claimed the context's notifications, in epoch
-- milliseconds; NULL if none has, or the next claim is to start afresh.
ALTER TABLE contexts ADD COLUMN watched INTEGER;
-- Whether the user turned the context's notifications off.
ALTER TABLE contexts ADD COLUMN muted BOOLEAN NOT NULL DEFAULT FALSE;

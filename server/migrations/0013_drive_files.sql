-- What's known about Google Drive files that items refer to, looked up with
-- any Google account that can see them. `name` is NULL when none could.
CREATE TABLE drive_files (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT,
    url TEXT,
    icon TEXT,
    checked INTEGER NOT NULL
);

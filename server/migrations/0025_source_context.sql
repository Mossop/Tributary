-- Every source belongs to exactly one context. A source that was shown in
-- several keeps the first of them by position (and one in none, which
-- shouldn't exist, gets the first context). Deleting a context is refused
-- while it has sources, so there's no delete cascade; renames cascade.
CREATE TABLE sources_new (
    id TEXT PRIMARY KEY NOT NULL,
    type TEXT NOT NULL,
    name TEXT NOT NULL,
    config TEXT NOT NULL DEFAULT '{}',
    due_days INTEGER,
    due_business_days BOOLEAN NOT NULL DEFAULT FALSE,
    due_from TEXT,
    context_id TEXT NOT NULL REFERENCES contexts (id) ON UPDATE CASCADE
);

INSERT INTO sources_new
    (id, type, name, config, due_days, due_business_days, due_from, context_id)
SELECT s.id, s.type, s.name, s.config, s.due_days, s.due_business_days, s.due_from,
       COALESCE(
           (SELECT c.id FROM source_contexts sc JOIN contexts c ON c.id = sc.context_id
            WHERE sc.source_id = s.id ORDER BY c.position, c.rowid LIMIT 1),
           (SELECT id FROM contexts ORDER BY position, rowid LIMIT 1)
       )
FROM sources s;

DROP TABLE source_contexts;
DROP TABLE sources;
ALTER TABLE sources_new RENAME TO sources;

-- A source can be in several contexts, and its items are in each. A context
-- going takes its memberships with it; the API refuses to delete one that
-- would leave a source in none. Renames cascade.
CREATE TABLE source_contexts (
    source_id TEXT NOT NULL REFERENCES sources (id) ON DELETE CASCADE,
    context_id TEXT NOT NULL REFERENCES contexts (id) ON UPDATE CASCADE ON DELETE CASCADE,
    PRIMARY KEY (source_id, context_id)
);
CREATE INDEX source_contexts_context ON source_contexts (context_id);

INSERT INTO source_contexts (source_id, context_id)
SELECT id, context_id FROM sources;

-- Dropped in place: rebuilding `sources` would delete everything stored for
-- it through the foreign keys' cascade.
ALTER TABLE sources DROP COLUMN context_id;

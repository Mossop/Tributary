-- Phabricator's "Patches to work on" (`work`) and "Patches ready to land"
-- (`land`) lists become one, "My patches" (`mine`). Where a context has both
-- for one account, the `land` source goes: its items and jobs move to the
-- `work` one first, as the regroup on startup deletes groups left without
-- items, with their state, and jobs keep the user's state for them. They're
-- replaced at that source's next fetch.

CREATE TEMPORARY TABLE phabricator_merges AS
SELECT land.id AS land_id,
       (SELECT work.id FROM sources work
        WHERE work.type = 'phabricator'
          AND json_extract(work.config, '$.list') = 'work'
          AND work.context_id = land.context_id
          AND json_extract(work.config, '$.account') = json_extract(land.config, '$.account')
        ORDER BY work.id LIMIT 1) AS work_id
FROM sources land
WHERE land.type = 'phabricator' AND json_extract(land.config, '$.list') = 'land';

DELETE FROM phabricator_merges WHERE work_id IS NULL;

UPDATE OR IGNORE items
SET source_id = (SELECT work_id FROM phabricator_merges WHERE land_id = items.source_id)
WHERE source_id IN (SELECT land_id FROM phabricator_merges);

UPDATE OR IGNORE jobs
SET source_id = (SELECT work_id FROM phabricator_merges WHERE land_id = jobs.source_id)
WHERE source_id IN (SELECT land_id FROM phabricator_merges);

-- Explicitly, rather than relying on foreign keys being enforced here.
DELETE FROM items WHERE source_id IN (SELECT land_id FROM phabricator_merges);
DELETE FROM jobs WHERE source_id IN (SELECT land_id FROM phabricator_merges);
DELETE FROM agenda_events WHERE source_id IN (SELECT land_id FROM phabricator_merges);
DELETE FROM source_status WHERE source_id IN (SELECT land_id FROM phabricator_merges);
DELETE FROM link_labels WHERE source_id IN (SELECT land_id FROM phabricator_merges);
DELETE FROM sources WHERE id IN (SELECT land_id FROM phabricator_merges);

DROP TABLE phabricator_merges;

UPDATE sources
SET config = json_set(config, '$.list', 'mine')
WHERE type = 'phabricator' AND json_extract(config, '$.list') IN ('work', 'land');

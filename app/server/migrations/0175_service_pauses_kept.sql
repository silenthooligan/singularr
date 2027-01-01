-- Singularr can turn off the own work of six services now, not only what Radarr and Sonarr search:
-- rules, sources, cleaners and who may ask. What was on is kept in one shape for all of them.
LOCK TABLE service_pauses IN ACCESS EXCLUSIVE MODE;
ALTER TABLE service_pauses RENAME COLUMN indexers TO kept;
-- [{id, name, set}]: each part as it was set.
UPDATE service_pauses SET kept = coalesce(
    (SELECT jsonb_agg(jsonb_build_object('id', p->>'id', 'name', p->>'name',
                'set', jsonb_build_object('rss', p->'rss', 'search', p->'search')) ORDER BY n)
       FROM jsonb_array_elements(kept) WITH ORDINALITY x(p, n)), '[]');

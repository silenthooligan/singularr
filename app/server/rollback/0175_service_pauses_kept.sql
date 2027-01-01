-- The version before turns only Radarr and Sonarr on again, and reads what was on in its own shape.
-- Give the other jobs back first, in Singularr.
BEGIN;
LOCK TABLE _sqlx_migrations, service_pauses IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 175 AND success AND description = 'service pauses kept';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0175 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 175 OR (version <> 175 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0175';
    END IF;
    IF EXISTS (SELECT FROM service_pauses, jsonb_array_elements(kept) p
               WHERE NOT (p->'set' ? 'rss' AND p->'set' ? 'search')) THEN
        RAISE EXCEPTION 'A service is still paused that the version before cannot turn on again';
    END IF;
END $$;
UPDATE service_pauses SET kept = coalesce(
    (SELECT jsonb_agg(jsonb_build_object('id', (p->>'id')::bigint, 'name', p->>'name',
                'rss', p->'set'->'rss', 'search', p->'set'->'search') ORDER BY n)
       FROM jsonb_array_elements(kept) WITH ORDINALITY x(p, n)), '[]');
ALTER TABLE service_pauses RENAME COLUMN kept TO indexers;
DELETE FROM _sqlx_migrations WHERE version = 175;
COMMIT;

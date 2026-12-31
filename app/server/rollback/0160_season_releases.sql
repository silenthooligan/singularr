-- Stop the services first.
BEGIN;
LOCK TABLE _sqlx_migrations, native_search_offers, native_grabs, native_search_checks IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 160 AND success AND description = 'season releases';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0160 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 160 OR (version <> 160 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0160';
    END IF;
END $$;
-- The version before knows no folder kept for a quality profile.
UPDATE defined_libraries SET definition=jsonb_set(definition,'{destinations}',
    (SELECT jsonb_agg(d-'profile' ORDER BY n)
     FROM jsonb_array_elements(definition->'destinations') WITH ORDINALITY AS x(d,n)))
 WHERE definition @? '$.destinations[*].profile';
ALTER TABLE native_search_offers DROP COLUMN episodes, DROP COLUMN season_held;
ALTER TABLE native_grabs DROP COLUMN asked_episode;
ALTER TABLE native_search_checks DROP COLUMN season_at;
DELETE FROM _sqlx_migrations WHERE version = 160;
COMMIT;

-- Stop Singularr first. The older reader holds gaps without this evidence.
BEGIN;
LOCK TABLE _sqlx_migrations, title_server IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 101 AND success AND description = 'plex episode counts';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0101 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 101 OR (version <> 101 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0101';
    END IF;
END $$;
ALTER TABLE title_server DROP COLUMN listed_episodes;
DELETE FROM _sqlx_migrations WHERE version = 101;
COMMIT;

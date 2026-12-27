-- Stop the services first. This drops the identity check, keeping the monitoring choices.
BEGIN;
LOCK TABLE _sqlx_migrations, native_monitoring, native_grabs IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 116 AND success AND description = 'episode identity';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0116 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 116 OR (version <> 116 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0116';
    END IF;
END $$;
ALTER TABLE native_grabs DROP COLUMN episode_tmdb_id;
ALTER TABLE native_monitoring DROP COLUMN episode_tmdb_id;
DELETE FROM _sqlx_migrations WHERE version = 116;
COMMIT;

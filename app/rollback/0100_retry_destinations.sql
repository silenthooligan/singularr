-- Stop Singularr before running this script as the migration owner.
-- The previous migration still preserves each held job.
BEGIN;
LOCK TABLE _sqlx_migrations, failed_client_outages IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
        WHERE version = 100 AND success AND description = 'retry destinations';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0100 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 100 OR (version <> 100 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0100';
    END IF;
END $$;
DROP TABLE failed_client_outages;
DELETE FROM _sqlx_migrations WHERE version = 100;
COMMIT;

-- Stop Singularr before running this script as the migration owner.
-- Leave held searches waiting for an owner. Downgrading must never enqueue them.
BEGIN;
LOCK TABLE _sqlx_migrations, failed_releases IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
        WHERE version = 99 AND success AND description = 'failed client hold';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0099 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 99 OR (version <> 99 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0099';
    END IF;
END $$;
UPDATE failed_releases SET search_reason = 'Client errors. Search again by hand' WHERE client_hold;
DROP INDEX failed_releases_held_client;
ALTER TABLE failed_releases DROP COLUMN client_hold;
DELETE FROM _sqlx_migrations WHERE version = 99;
COMMIT;

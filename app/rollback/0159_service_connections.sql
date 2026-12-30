-- Stop the services first. Never discard a service's credentials on rollback.
BEGIN;
LOCK TABLE _sqlx_migrations, service_connections IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 159 AND success AND description = 'service connections';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0159 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 159 OR (version <> 159 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0159';
    END IF;
    IF EXISTS (SELECT FROM service_connections WHERE sealed IS NOT NULL) THEN
        RAISE EXCEPTION 'Rollback would discard a connected service';
    END IF;
END $$;
DROP TABLE service_connections;
DELETE FROM _sqlx_migrations WHERE version = 159;
COMMIT;

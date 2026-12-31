-- Stop the services first. Never discard a manager credential on rollback.
BEGIN;
LOCK TABLE _sqlx_migrations, manager_connections IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 113 AND success AND description = 'manager connections';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0113 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 113 OR (version <> 113 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0113';
    END IF;
    IF EXISTS (SELECT FROM manager_connections) THEN
        RAISE EXCEPTION 'Rollback would discard a manager credential';
    END IF;
END $$;
DROP TABLE manager_connections;
DELETE FROM _sqlx_migrations WHERE version = 113;
COMMIT;

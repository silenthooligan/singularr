-- The earlier version keeps no record of backups and their checks: both tables go. Their rows
-- describe this host's backup folders; the folders themselves stay where they are.
BEGIN;
LOCK TABLE _sqlx_migrations, backups, restore_checks IN ACCESS EXCLUSIVE MODE;
DO $$ BEGIN
    IF (SELECT max(version) FROM _sqlx_migrations) IS DISTINCT FROM 75
        OR NOT EXISTS (SELECT FROM _sqlx_migrations WHERE version=75 AND success AND description='backups') THEN
        RAISE EXCEPTION 'Expected migration 75 to be the latest applied migration';
    END IF;
END $$;
DROP TABLE restore_checks;
DROP TABLE backups;
DELETE FROM _sqlx_migrations WHERE version=75;
COMMIT;

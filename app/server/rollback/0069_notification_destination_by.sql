-- The earlier version does not read who set a channel's destination: the column goes.
BEGIN;
LOCK TABLE _sqlx_migrations, notification_channels IN ACCESS EXCLUSIVE MODE;
DO $$ BEGIN
    IF (SELECT max(version) FROM _sqlx_migrations) IS DISTINCT FROM 69
        OR NOT EXISTS (SELECT FROM _sqlx_migrations WHERE version=69 AND success AND description='notification destination by') THEN
        RAISE EXCEPTION 'Expected migration 69 to be the latest applied migration';
    END IF;
END $$;
ALTER TABLE notification_channels DROP COLUMN destination_by;
DELETE FROM _sqlx_migrations WHERE version=69;
COMMIT;

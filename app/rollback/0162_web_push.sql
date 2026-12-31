-- Never discard the signing key on rollback while a device is turned on: it was subscribed with
-- that key, and the version before has no type of channel for it. Remove the devices first.
BEGIN;
LOCK TABLE _sqlx_migrations, push_signing_key, notification_channels IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 162 AND success AND description = 'web push';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0162 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 162 OR (version <> 162 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0162';
    END IF;
    IF EXISTS (SELECT FROM notification_channels WHERE type = 'push') THEN
        RAISE EXCEPTION 'Rollback would leave devices without their signing key';
    END IF;
END $$;
DROP INDEX notification_devices;
DROP TABLE push_signing_key;
DELETE FROM _sqlx_migrations WHERE version = 162;
COMMIT;

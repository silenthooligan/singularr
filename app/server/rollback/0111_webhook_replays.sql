-- Stop both services first. Resolve manual attempts on the current version.
BEGIN;
LOCK TABLE _sqlx_migrations, notification_deliveries IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 111 AND success AND description = 'webhook replays';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0111 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 111 OR (version <> 111 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0111';
    END IF;
    IF EXISTS (SELECT FROM notification_deliveries
               WHERE state IN ('replay_pending', 'replay_sending')) THEN
        RAISE EXCEPTION 'A manual delivery is queued or in progress';
    END IF;
END $$;
DROP INDEX notification_deliveries_replay_due;
ALTER TABLE notification_deliveries
    DROP CONSTRAINT notification_deliveries_state_check,
    ADD CONSTRAINT notification_deliveries_state_check
        CHECK (state IN ('pending', 'sending', 'sent', 'failed'));
DELETE FROM _sqlx_migrations WHERE version = 111;
COMMIT;

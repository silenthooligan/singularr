-- The version before tells every channel at once. What still waits for the end of quiet hours or
-- for a daily message goes with the rules, and the channels of the four new types are turned off:
-- that version cannot send to them.
BEGIN;
LOCK TABLE _sqlx_migrations, notification_channels, notification_held IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 169 AND success AND description = 'notification rules';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0169 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 169 OR (version <> 169 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0169';
    END IF;
END $$;
UPDATE notification_channels SET enabled = false
 WHERE enabled AND type IN ('teams', 'matrix', 'pushbullet', 'apprise');
DROP TABLE notification_held;
ALTER TABLE notification_channels DROP COLUMN rules;
DELETE FROM _sqlx_migrations WHERE version = 169;
COMMIT;

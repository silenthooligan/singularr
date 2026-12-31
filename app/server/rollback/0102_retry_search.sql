-- Stop Singularr first. Do not turn a delayed search into an immediate send.
BEGIN;
LOCK TABLE _sqlx_migrations, failed_releases IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 102 AND success AND description = 'retry search';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0102 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 102 OR (version <> 102 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0102';
    END IF;
END $$;
UPDATE failed_releases
   SET search = 'skipped', client_hold = false, search_reason = 'Retry canceled on rollback'
 WHERE (search = 'due' OR client_hold) AND retry_at IS NOT NULL;
ALTER TABLE failed_releases
    DROP COLUMN retry_at,
    DROP COLUMN interruptions;
DELETE FROM _sqlx_migrations WHERE version = 102;
COMMIT;

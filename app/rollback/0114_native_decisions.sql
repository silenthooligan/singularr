-- Stop the services first. Restoring the old version discards the replay cache.
BEGIN;
LOCK TABLE _sqlx_migrations, native_decisions IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 114 AND success AND description = 'native decisions';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0114 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 114 OR (version <> 114 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0114';
    END IF;
END $$;
DROP TABLE native_decisions;
DELETE FROM _sqlx_migrations WHERE version = 114;
COMMIT;

-- Stop Singularr before running this script as the migration owner.
-- An older release cannot protect a trial folder from normal cleanup.
BEGIN;
LOCK TABLE _sqlx_migrations, processing_runs IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
        WHERE version = 97 AND success AND description = 'processing trials';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0097 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 97 OR (version <> 97 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0097';
    END IF;
    IF EXISTS (SELECT FROM processing_runs WHERE trial) THEN
        RAISE EXCEPTION 'Processing trials remain. Preserve their run folders and use a pre-upgrade backup.';
    END IF;
END $$;

DROP INDEX processing_runs_one_open_source;
CREATE UNIQUE INDEX processing_runs_one_open_source ON processing_runs (source_path)
    WHERE controller AND state IN ('queued', 'staged', 'waiting', 'working', 'handing_back');
ALTER TABLE processing_runs DROP COLUMN trial;
DELETE FROM _sqlx_migrations WHERE version = 97;
COMMIT;

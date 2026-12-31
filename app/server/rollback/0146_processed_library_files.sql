-- The originals of processed files stay in the recovery folders, but without their rows nothing
-- brings them back: bring back or remove them first. The check below refuses while one is kept.
BEGIN;
LOCK TABLE _sqlx_migrations, native_replacements, native_import_files IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=146 AND success AND description='processed library files';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>146 OR (version<>146 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0146 must be the last applied migration';
    END IF;
    IF EXISTS (SELECT FROM native_replacements WHERE import_id IS NULL AND released_at IS NULL) THEN
        RAISE EXCEPTION 'The original of a processed file is still kept';
    END IF;
END $$;
DELETE FROM native_replacements WHERE import_id IS NULL;
ALTER TABLE native_replacements ALTER COLUMN import_id SET NOT NULL;
ALTER TABLE native_import_files DROP COLUMN listed_at;
DELETE FROM _sqlx_migrations WHERE version=146;
COMMIT;

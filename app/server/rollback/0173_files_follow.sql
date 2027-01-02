-- Stop Singularr before running this script as the migration owner.
BEGIN;
LOCK TABLE _sqlx_migrations, native_file_changes, native_replacements IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=173 AND success AND description='files follow';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>173 OR (version<>173 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0173 must be the last applied migration';
    END IF;
    -- The version before could not bring back what was kept with an original.
    IF EXISTS (SELECT FROM native_file_changes WHERE action='follow' AND files->0->>'to' IS NULL
        AND done_at IS NOT NULL AND undone_at IS NULL AND purged_at IS NULL) THEN
        RAISE EXCEPTION 'Files are kept with replaced originals. Use a pre-upgrade backup.';
    END IF;
END $$;
UPDATE library_subtitles SET change_id=NULL
 WHERE change_id IN (SELECT id FROM native_file_changes WHERE action='follow');
DELETE FROM native_file_changes WHERE action='follow';
ALTER TABLE native_file_changes
    DROP CONSTRAINT native_file_changes_follows,
    DROP CONSTRAINT native_file_changes_action_check,
    ADD CONSTRAINT native_file_changes_action_check CHECK (action IN ('rename', 'delete', 'move')),
    DROP COLUMN replacement;
ALTER TABLE native_replacements DROP COLUMN follow_at;
DELETE FROM _sqlx_migrations WHERE version=173;
COMMIT;

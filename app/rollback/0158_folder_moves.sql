-- Stop Singularr before running this script as the migration owner.
BEGIN;
LOCK TABLE _sqlx_migrations, native_file_changes IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=158 AND success AND description='folder moves';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>158 OR (version<>158 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0158 must be the last applied migration';
    END IF;
    -- The version before knows neither where a moved folder went nor how to take it back.
    IF EXISTS (SELECT FROM native_file_changes WHERE action='move' AND act_id IS NOT NULL) THEN
        RAISE EXCEPTION 'Moves of folders are recorded. Use a pre-upgrade backup.';
    END IF;
END $$;
DELETE FROM native_file_changes WHERE act_id IS NULL;
DROP INDEX native_file_changes_asked_for;
ALTER TABLE native_file_changes
    DROP CONSTRAINT native_file_changes_asked,
    DROP CONSTRAINT native_file_changes_action_check,
    ADD CONSTRAINT native_file_changes_action_check CHECK (action IN ('rename', 'delete')),
    ALTER COLUMN act_id SET NOT NULL;
DELETE FROM _sqlx_migrations WHERE version=158;
COMMIT;

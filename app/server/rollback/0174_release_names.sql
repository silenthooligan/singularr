-- Stop Singularr before running this script as the migration owner.
BEGIN;
LOCK TABLE _sqlx_migrations, file_releases, manager_history IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=174 AND success AND description='release names';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>174 OR (version<>174 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0174 must be the last applied migration';
    END IF;
END $$;
DROP INDEX manager_history_tmdb;
ALTER TABLE file_releases DROP COLUMN release_name;
DELETE FROM _sqlx_migrations WHERE version=174;
COMMIT;

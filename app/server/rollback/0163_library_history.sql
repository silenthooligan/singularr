-- The history loses what changed in the libraries' folders outside Singularr. Nothing else reads it.
BEGIN;
LOCK TABLE _sqlx_migrations, library_outside_changes IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 163 AND success AND description = 'library history';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0163 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 163 OR (version <> 163 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0163';
    END IF;
END $$;
DROP INDEX manager_history_title;
DROP TABLE library_outside_changes;
DELETE FROM _sqlx_migrations WHERE version = 163;
COMMIT;

BEGIN;
LOCK TABLE _sqlx_migrations, native_replacements, native_file_changes IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=135 AND success AND description='kept files checked';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>135 OR (version<>135 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0135 must be the last applied migration';
    END IF;
END $$;
ALTER TABLE public.native_replacements DROP COLUMN checked_at, DROP COLUMN lost;
ALTER TABLE public.native_file_changes DROP COLUMN checked_at, DROP COLUMN lost;
DELETE FROM _sqlx_migrations WHERE version=135;
COMMIT;

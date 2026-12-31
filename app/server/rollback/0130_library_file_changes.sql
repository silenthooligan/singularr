BEGIN;
LOCK TABLE _sqlx_migrations, native_file_changes IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=130 AND success AND description='library file changes';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>130 OR (version<>130 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0130 must be the last applied migration';
    END IF;
END $$;
DROP TABLE public.native_file_changes;
DELETE FROM _sqlx_migrations WHERE version=130;
COMMIT;

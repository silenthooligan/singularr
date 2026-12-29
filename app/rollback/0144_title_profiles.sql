BEGIN;
LOCK TABLE _sqlx_migrations, native_title_profiles, monitoring_transfers IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=144 AND success AND description='title profiles';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>144 OR (version<>144 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0144 must be the last applied migration';
    END IF;
END $$;
ALTER TABLE public.monitoring_transfers DROP COLUMN before_titles, DROP COLUMN after_titles;
DROP TABLE public.native_title_profiles;
DELETE FROM _sqlx_migrations WHERE version=144;
COMMIT;

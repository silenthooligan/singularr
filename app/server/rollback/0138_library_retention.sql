BEGIN;
LOCK TABLE _sqlx_migrations, library_retention, library_leaving, library_keeps IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=138 AND success AND description='library retention';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>138 OR (version<>138 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0138 must be the last applied migration';
    END IF;
END $$;
DROP TABLE public.library_keeps;
DROP TABLE public.library_leaving;
DROP TABLE public.library_retention;
DELETE FROM _sqlx_migrations WHERE version=138;
COMMIT;

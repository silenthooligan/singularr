BEGIN;
LOCK TABLE _sqlx_migrations, native_search_schedules IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=128 AND success AND description='scheduled search';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>128 OR (version<>128 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0128 must be the last applied migration';
    END IF;
END $$;
DROP TABLE public.native_live_searches;
DROP TABLE public.native_search_checks;
DROP TABLE public.native_search_titles;
DROP TABLE public.native_search_schedules;
DELETE FROM _sqlx_migrations WHERE version=128;
COMMIT;

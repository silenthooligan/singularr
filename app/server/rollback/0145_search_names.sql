BEGIN;
LOCK TABLE _sqlx_migrations, native_search_titles, native_search_checks IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=145 AND success AND description='search names';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>145 OR (version<>145 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0145 must be the last applied migration';
    END IF;
END $$;
ALTER TABLE public.native_search_titles DROP COLUMN other_keys;
ALTER TABLE public.native_search_checks DROP COLUMN promised;
DELETE FROM _sqlx_migrations WHERE version=145;
COMMIT;

BEGIN;
LOCK TABLE _sqlx_migrations, native_search_checks IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=150 AND success AND description='search below quality';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>150 OR (version<>150 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0150 must be the last applied migration';
    END IF;
END $$;
ALTER TABLE public.native_search_checks DROP COLUMN below_quality;
DELETE FROM _sqlx_migrations WHERE version=150;
COMMIT;

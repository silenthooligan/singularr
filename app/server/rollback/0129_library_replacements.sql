BEGIN;
LOCK TABLE _sqlx_migrations, native_search_schedules, native_search_checks, native_imports, native_replacements IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=129 AND success AND description='library replacements';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>129 OR (version<>129 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0129 must be the last applied migration';
    END IF;
END $$;
DROP TABLE public.native_replacements;
ALTER TABLE public.native_imports DROP COLUMN replace_problem, DROP COLUMN replace_next_at;
ALTER TABLE public.native_search_checks DROP COLUMN upgrade;
ALTER TABLE public.native_search_schedules DROP COLUMN upgrades, DROP COLUMN replace_mode,
    DROP COLUMN replace_limit, DROP COLUMN keep_days, DROP COLUMN keep_since;
DELETE FROM _sqlx_migrations WHERE version=129;
COMMIT;

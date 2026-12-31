BEGIN;
LOCK TABLE _sqlx_migrations, library_subtitles, native_imports, native_replacements IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=132 AND success AND description='library subtitles';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>132 OR (version<>132 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0132 must be the last applied migration';
    END IF;
END $$;
ALTER TABLE public.native_replacements DROP COLUMN subtitles_at, DROP COLUMN subtitles_back_at;
ALTER TABLE public.native_imports DROP COLUMN subtitles_at;
DROP TABLE public.library_subtitles;
DELETE FROM _sqlx_migrations WHERE version=132;
COMMIT;

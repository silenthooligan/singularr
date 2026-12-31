BEGIN;
LOCK TABLE _sqlx_migrations, copies, file_releases IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=151 AND success AND description='file releases';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>151 OR (version<>151 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0151 must be the last applied migration';
    END IF;
END $$;
DROP TRIGGER keep_file_releases ON public.copies;
DROP FUNCTION public.keep_file_releases();
DROP TABLE public.file_releases;
DELETE FROM _sqlx_migrations WHERE version=151;
COMMIT;

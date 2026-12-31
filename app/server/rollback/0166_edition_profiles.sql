-- The quality profiles of single editions are lost: each follows its title again. So are the editions
-- given to files by hand: each file is read by its name and its record again.
BEGIN;
LOCK TABLE _sqlx_migrations, native_title_editions, file_releases IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=166 AND success AND description='edition profiles';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>166 OR (version<>166 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0166 must be the last applied migration';
    END IF;
END $$;
ALTER TABLE public.native_title_editions DROP COLUMN profile;
ALTER TABLE public.file_releases DROP COLUMN edition_set, DROP COLUMN made_from,
    DROP COLUMN made_edition;
DELETE FROM _sqlx_migrations WHERE version=166;
COMMIT;

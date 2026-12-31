-- The numbers found for titles are lost: a title goes by what its manager says again. One that goes
-- by a number of TVDB's or TVmaze's keeps it and has no record until 0167 is applied again.
BEGIN;
LOCK TABLE _sqlx_migrations, title_numbers, metadata_cache, title_reads IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=167 AND success AND description='title numbers';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>167 OR (version<>167 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0167 must be the last applied migration';
    END IF;
END $$;
DROP TABLE public.title_numbers;
ALTER TABLE public.metadata_cache DROP COLUMN gone_at;
ALTER TABLE public.title_reads DROP COLUMN lost_at;
DELETE FROM _sqlx_migrations WHERE version=167;
COMMIT;

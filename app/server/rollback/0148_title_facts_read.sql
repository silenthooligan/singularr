BEGIN;
LOCK TABLE _sqlx_migrations, title_reads, title_days, server_file_streams, native_title_profiles,
  title_tags, title_engines IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=148 AND success AND description='title facts read';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>148 OR (version<>148 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0148 must be the last applied migration';
    END IF;
END $$;
DROP TRIGGER keep_title_tags ON public.title_engines;
DROP FUNCTION public.keep_title_tags();
DROP FUNCTION public.title_tags_of(bigint);
DROP TABLE public.title_tags;
DROP TRIGGER browse_change ON public.native_title_profiles;
DROP TRIGGER browse_membership ON public.native_title_profiles;
DROP VIEW public.own_episodes;
DROP TABLE public.server_file_streams;
DROP TABLE public.title_days;
DROP TABLE public.title_reads;
DELETE FROM _sqlx_migrations WHERE version=148;
COMMIT;

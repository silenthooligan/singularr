BEGIN;
LOCK TABLE _sqlx_migrations, title_lists, title_list_sources, title_list_entries, title_list_added,
  title_exclusions IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=149 AND success AND description='title lists';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>149 OR (version<>149 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0149 must be the last applied migration';
    END IF;
END $$;
DROP TABLE public.title_exclusions;
DROP TABLE public.title_list_added;
DROP TABLE public.title_list_entries;
DROP TABLE public.title_list_sources;
DROP TABLE public.title_lists;
DELETE FROM _sqlx_migrations WHERE version=149;
COMMIT;

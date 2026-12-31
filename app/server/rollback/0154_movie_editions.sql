-- The editions chosen for movies are lost: any edition of them will do again.
BEGIN;
LOCK TABLE _sqlx_migrations, native_title_editions, native_search_checks IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=154 AND success AND description='movie editions';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>154 OR (version<>154 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0154 must be the last applied migration';
    END IF;
END $$;
DELETE FROM native_search_checks WHERE edition IS NOT NULL;
ALTER TABLE public.native_search_checks
    DROP CONSTRAINT native_search_checks_edition,
    DROP CONSTRAINT native_search_checks_scope,
    ADD CONSTRAINT native_search_checks_scope
        UNIQUE NULLS NOT DISTINCT (library_id, tmdb_id, season, episode),
    DROP COLUMN edition,
    DROP COLUMN edition_label;
-- What was searched by edition is read again for any.
UPDATE native_search_titles t SET next_at=now()
 WHERE EXISTS (SELECT FROM native_title_editions e
                WHERE e.library_id=t.library_id AND e.tmdb_id=t.tmdb_id);
DROP TABLE public.native_title_editions;
DELETE FROM _sqlx_migrations WHERE version=154;
COMMIT;

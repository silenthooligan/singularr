-- Deliberate operator rollback. Stop the service/refresh workers first, then run this file
-- as the migration owner, e.g. psql -v ON_ERROR_STOP=1 -f server/rollback/0050_movie_browse_index.sql.
-- The previous binary can then validate the remaining SQLx ledger and serve its existing catalog.
BEGIN;
LOCK TABLE _sqlx_migrations IN ACCESS EXCLUSIVE MODE;
DO $$ BEGIN
    IF EXISTS (SELECT 1 FROM _sqlx_migrations WHERE version > 50) OR NOT EXISTS (
        SELECT 1 FROM _sqlx_migrations WHERE version=50 AND success AND description='movie browse index'
    ) THEN
        RAISE EXCEPTION 'Expected migration 0050_movie_browse_index to be the latest applied migration';
    END IF;
END $$;

DO $$
DECLARE rel text;
BEGIN
    FOREACH rel IN ARRAY ARRAY['titles','title_engines','copies','untracked_files','title_editions','libraries',
        'requests','discover_items','request_rating_sets','metadata_cache','title_server','downloads'] LOOP
        EXECUTE format('DROP TRIGGER browse_membership ON %I',rel);
        EXECUTE format('DROP TRIGGER browse_change ON %I',rel);
        EXECUTE format('DROP TRIGGER browse_truncate ON %I',rel);
    END LOOP;
    FOREACH rel IN ARRAY ARRAY['settings','policy_versions','policy_models'] LOOP
        EXECUTE format('DROP TRIGGER browse_policy ON %I',rel);
        EXECUTE format('DROP TRIGGER browse_truncate ON %I',rel);
    END LOOP;
END $$;
DROP TRIGGER browse_clock ON title_server;
DROP FUNCTION movie_browse_motion(downloads), movie_browse_title_changed(), movie_browse_child_changed(),
    movie_browse_provider_changed(), movie_browse_library_changed(), movie_browse_policy_changed(),
    movie_browse_expand_sources(integer), movie_browse_enqueue_sources(text,text[]), movie_browse_enqueue(bigint[]),
    movie_browse_truncated();
DROP FUNCTION movie_browse_plex_competes(bigint);
DROP INDEX titles_movie_browse_cursor, title_server_browse_library, downloads_movie_browse_title;
DROP TABLE movie_browse_dirty, movie_browse_source_dirty, movie_browse_state, movie_browse_titles;
DROP SEQUENCE movie_browse_revision_seq;
DROP COLLATION movie_browse_text;
DELETE FROM _sqlx_migrations WHERE version=50;
COMMIT;

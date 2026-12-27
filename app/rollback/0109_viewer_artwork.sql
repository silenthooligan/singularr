-- Stop both services. The viewer can keep reading the original list.
-- Only the optional copy of the placeholder in the database is discarded.
BEGIN;
LOCK TABLE _sqlx_migrations, artwork_references, discover_items IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
    readers name[];
    reader name;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 109 AND success AND description = 'viewer artwork';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0109 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 109 OR (version <> 109 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0109';
    END IF;
    -- Rebuilding a view drops its grants. Keep the existing portal readers,
    -- including installations with a custom role name.
    SELECT ARRAY(SELECT r.rolname FROM pg_class c
        CROSS JOIN LATERAL aclexplode(c.relacl) a
        JOIN pg_roles r ON r.oid=a.grantee
        WHERE c.oid='public.face_discover'::regclass AND a.grantee<>c.relowner
          AND a.privilege_type='SELECT') INTO readers;
    DROP VIEW public.face_discover;
    CREATE VIEW public.face_discover WITH (security_barrier) AS
        SELECT list, position, kind, tmdb_id, title, year, overview, rating, poster_path, backdrop_path,
               fetched_at FROM public.discover_items;
    FOREACH reader IN ARRAY readers LOOP
        EXECUTE format('GRANT SELECT ON public.face_discover TO %I',reader);
    END LOOP;
END $$;
ALTER TABLE artwork_references DROP COLUMN thumbhash;
DELETE FROM _sqlx_migrations WHERE version = 109;
COMMIT;

BEGIN;
LOCK TABLE _sqlx_migrations IN ACCESS EXCLUSIVE MODE;
DO $$ BEGIN
    IF (SELECT max(version) FROM _sqlx_migrations) IS DISTINCT FROM 53
        OR NOT EXISTS (SELECT FROM _sqlx_migrations WHERE version=53 AND success AND description='plex library links') THEN
        RAISE EXCEPTION 'Expected migration 53 to be the latest applied migration';
    END IF;
    IF EXISTS (SELECT FROM defined_libraries WHERE definition ? 'plexSource')
       OR EXISTS (SELECT FROM defined_library_revisions WHERE definition ? 'plexSource') THEN
        RAISE EXCEPTION 'This installation has linked library history that requires migration 53';
    END IF;
END $$;
DROP VIEW defined_plex_titles;
DROP INDEX title_server_section_titles;
DROP VIEW defined_plex_sections;
DROP VIEW linkable_plex_sections;
DROP INDEX defined_library_plex_source;
DELETE FROM _sqlx_migrations WHERE version=53;
COMMIT;

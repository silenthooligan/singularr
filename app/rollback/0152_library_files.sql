-- The files of Singularr's own libraries are listed by their media server again, at that server's
-- next pass. What an owner said of a folder is lost.
BEGIN;
LOCK TABLE _sqlx_migrations, library_items, library_folders, library_files,
  library_places, libraries, copies,
  title_server, section_evidence, request_inventory_checks IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=152 AND success AND description='library files';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>152 OR (version<>152 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0152 must be the last applied migration';
    END IF;
END $$;
DELETE FROM request_inventory_checks WHERE server='singularr';
DELETE FROM copies WHERE engine='singularr';
DELETE FROM title_server WHERE server='singularr';
DELETE FROM section_evidence WHERE library IN (SELECT id FROM libraries WHERE integration='singularr');
DELETE FROM libraries WHERE integration='singularr';
-- The names of the view stay: only its text goes back.
CREATE OR REPLACE VIEW public.defined_plex_sections AS
SELECT d.id, s.library, s.source, s.section, s.kind
FROM public.defined_libraries d JOIN public.linkable_plex_sections s
  ON d.definition->'plexSource' = jsonb_build_object(
      'source', s.source, 'machine', s.machine, 'section', s.section, 'kind', s.kind)
  AND s.kind = CASE d.definition->>'kind' WHEN 'video' THEN 'homevideo' ELSE d.definition->>'kind' END
WHERE NOT d.archived;
DROP VIEW public.linked_server_sections;
DROP INDEX public.native_import_files_destination;
DROP TABLE public.library_files;
DROP TABLE public.library_folders;
DROP TABLE public.library_places;
DROP TABLE public.library_items;
DELETE FROM _sqlx_migrations WHERE version=152;
COMMIT;

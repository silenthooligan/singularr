BEGIN;
LOCK TABLE _sqlx_migrations, title_server, copies, defined_libraries IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=141 AND success AND description='libraries on every server';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>141 OR (version<>141 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0141 must be the last applied migration';
    END IF;
END $$;
-- A library on Jellyfin or Emby keeps its definition; without this migration its section reads as
-- not available, and the files read there leave at the server's next pass.
CREATE OR REPLACE VIEW public.request_plex_parts AS
SELECT p.id AS library,t.kind,t.tmdb_id,c.season_number,c.episode_numbers,
       c.arr_edition,ts.edition,ts.seen_at,
       CASE WHEN c.media_info->>'resolution' ~ '^[1-9][0-9]{1,4}x[1-9][0-9]{1,4}$'
            THEN split_part(c.media_info->>'resolution','x',1)::integer >= 3200 END AS is_4k
FROM copies c JOIN defined_plex_sections p ON p.library=c.library_id AND p.source=c.engine
JOIN titles t ON t.id=c.title_id
JOIN title_server ts ON ts.server=c.engine AND ts.library_id=c.library_id
  AND ts.title_id=c.title_id AND ts.rating_key=c.engine_title_id::text
WHERE t.tmdb_id IS NOT NULL AND CASE WHEN t.kind='movie'
  THEN c.engine_file_id=ANY(ts.readable_movie_parts) ELSE c.engine_file_id=ANY(ts.readable_episode_parts) END;
CREATE OR REPLACE VIEW linkable_plex_sections AS
SELECT l.id AS library, l.name AS observed_name, l.integration AS source, l.machine_id AS machine,
       l.section_key AS section, l.kind, l.managed_by AS discovered_manager,
       c.id::text AS configuration_id, coalesce(c.revision, 0) AS revision, c.display_name,
       coalesce(c.mode, 'discovery') AS mode, c.manager, c.profile, coalesce(c.visible, true) AS visible
FROM libraries l
JOIN engine_state e ON e.engine = l.integration AND e.kind = 'plex'
LEFT JOIN owner_library_configurations c
  ON (c.source, c.machine, c.section, c.kind) = (l.integration, l.machine_id, l.section_key, l.kind)
WHERE l.integration IS NOT NULL AND l.machine_id <> '' AND l.section_key IS NOT NULL
  AND l.kind IN ('movie', 'show', 'music', 'homevideo');
ALTER TABLE title_server DROP COLUMN item_number;
DELETE FROM _sqlx_migrations WHERE version=141;
COMMIT;

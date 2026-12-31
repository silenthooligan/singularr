-- Libraries on Jellyfin and Emby (#688). A Native library can stand for a section of any media
-- server, not of Plex alone.
--
-- A server names an item by its key. Plex's and Emby's are numbers, Jellyfin's are hexadecimal
-- ids. The files a library holds (`copies`) name their item by number, so each row keeps the
-- number of its key: a number as it is, a hexadecimal id as 2^52 plus its first 13 digits
-- (`singularr_connector_servers::jellyfin::item_number` makes the same one).
ALTER TABLE title_server ADD COLUMN item_number bigint GENERATED ALWAYS AS (
    CASE WHEN rating_key ~ '^[0-9]{1,15}$' THEN NULLIF(rating_key::bigint, 0)
         WHEN replace(rating_key, '-', '') ~ '^[0-9A-Fa-f]{13,}$'
         THEN 4503599627370496
              + ('x000' || left(replace(rating_key, '-', ''), 13))::bit(64)::bigint
    END) STORED;

-- The names stay: `plexSource` in a library's definition is the section it stands for, whichever
-- server it is on.
CREATE OR REPLACE VIEW linkable_plex_sections AS
SELECT l.id AS library, l.name AS observed_name, l.integration AS source, l.machine_id AS machine,
       l.section_key AS section, l.kind, l.managed_by AS discovered_manager,
       c.id::text AS configuration_id, coalesce(c.revision, 0) AS revision, c.display_name,
       coalesce(c.mode, 'discovery') AS mode, c.manager, c.profile, coalesce(c.visible, true) AS visible
FROM libraries l
JOIN engine_state e ON e.engine = l.integration AND e.kind IN ('plex', 'jellyfin', 'emby')
LEFT JOIN owner_library_configurations c
  ON (c.source, c.machine, c.section, c.kind) = (l.integration, l.machine_id, l.section_key, l.kind)
WHERE l.integration IS NOT NULL AND l.machine_id <> '' AND l.section_key IS NOT NULL
  AND l.kind IN ('movie', 'show', 'music', 'homevideo');

CREATE OR REPLACE VIEW public.request_plex_parts AS
SELECT p.id AS library,t.kind,t.tmdb_id,c.season_number,c.episode_numbers,
       c.arr_edition,ts.edition,ts.seen_at,
       CASE WHEN c.media_info->>'resolution' ~ '^[1-9][0-9]{1,4}x[1-9][0-9]{1,4}$'
            THEN split_part(c.media_info->>'resolution','x',1)::integer >= 3200 END AS is_4k
FROM copies c JOIN defined_plex_sections p ON p.library=c.library_id AND p.source=c.engine
JOIN titles t ON t.id=c.title_id
JOIN title_server ts ON ts.server=c.engine AND ts.library_id=c.library_id
  AND ts.title_id=c.title_id AND ts.item_number=c.engine_title_id
WHERE t.tmdb_id IS NOT NULL AND CASE WHEN t.kind='movie'
  THEN c.engine_file_id=ANY(ts.readable_movie_parts) ELSE c.engine_file_id=ANY(ts.readable_episode_parts) END;

-- Libraries of every type. Music, home videos and other videos join movies and shows, and the
-- folders Singularr reads belong to a library: each row a scan writes names its library and the
-- library folder it was found in, and each library keeps its own last scan. The music folder and
-- the home video folder of an installation become a Music and a Home videos library with every
-- row, note, cover path and the last scan they had. One transaction; app/rollback/0067_library_types.sql
-- takes an installation back right after it.

-- The types: movies, shows, music, home videos (personal recordings) and other videos.
DO $$
DECLARE c text;
BEGIN
    FOR c IN SELECT conname FROM pg_constraint
             WHERE conrelid = 'defined_libraries'::regclass AND contype = 'c'
               AND pg_get_constraintdef(oid) LIKE '%''kind''%'
    LOOP
        EXECUTE format('ALTER TABLE defined_libraries DROP CONSTRAINT %I', c);
    END LOOP;
END $$;
ALTER TABLE defined_libraries ADD CONSTRAINT defined_library_kind
    CHECK (definition->>'kind' IN ('movie', 'show', 'music', 'homevideo', 'video'));

-- The last scan of each library whose folders Singularr reads. `refused`: the folder whose
-- short listing the last scan refused, with its counts (`folder`, `known`, `found`, `gone`).
CREATE TABLE library_scans (
    library_id   text PRIMARY KEY REFERENCES defined_libraries (id),
    folders      text[] NOT NULL DEFAULT '{}',
    ok           boolean NOT NULL,
    last_scan_at timestamptz NOT NULL,
    last_ok_at   timestamptz,
    took_ms      bigint,
    error        text,
    counts       jsonb NOT NULL DEFAULT '{}',
    refused      jsonb
);

-- The library and the library folder (an absolute path) a row was found in. An artist folder is
-- one per library folder; a recording's path is relative to its library folder.
ALTER TABLE music_artists
    ADD COLUMN library_id text REFERENCES defined_libraries (id),
    ADD COLUMN root text;
ALTER TABLE home_movies
    ADD COLUMN library_id text REFERENCES defined_libraries (id),
    ADD COLUMN root text;

-- A media server section a library can stand for: movies, shows, music and personal media.
-- Home videos and other videos both stand for a section of personal media.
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

CREATE OR REPLACE VIEW defined_plex_sections AS
SELECT d.id, s.library, s.source, s.section, s.kind
FROM defined_libraries d JOIN linkable_plex_sections s
  ON d.definition->'plexSource' = jsonb_build_object(
      'source', s.source, 'machine', s.machine, 'section', s.section, 'kind', s.kind)
  AND s.kind = CASE d.definition->>'kind' WHEN 'video' THEN 'homevideo' ELSE d.definition->>'kind' END
WHERE NOT d.archived;

-- The folders of the old settings become libraries. A folder becomes one when it holds rows or
-- was once read; one that was never read leaves nothing to keep. Its folder is the root its last
-- scan read (the environment's or the default), without a last slash; the scan keeps the root
-- as it read it. It stands for the media server's section of its kind when exactly one is there
-- and no library holds it, and is named after that section. Each library made is journaled as
-- Add library journals one, under the journal's lock (0x4d514a524e4c).
DO $$
DECLARE
    src record;
    v_lib text;
    v_folder text;
    v_section jsonb;
    v_name text;
BEGIN
    FOR src IN
        SELECT 'music' AS kind, 'Music' AS name, 'upgrade:0067:music' AS creation_key,
               s.root, s.ok, s.last_scan_at, s.last_ok_at, s.took_ms, s.error, s.counts,
               EXISTS (SELECT FROM music_artists) AS held,
               '/media/music' AS fallback
        FROM (SELECT 1) one LEFT JOIN music_scan s ON s.id = 1
        UNION ALL
        SELECT 'homevideo', 'Home videos', 'upgrade:0067:homevideo',
               s.root, s.ok, s.last_scan_at, s.last_ok_at, s.took_ms, s.error, s.counts,
               EXISTS (SELECT FROM home_movies),
               '/media/homemovies'
        FROM (SELECT 1) one LEFT JOIN home_movie_scan s ON s.id = 1
    LOOP
        CONTINUE WHEN NOT (src.held OR coalesce(src.ok, false) OR src.last_ok_at IS NOT NULL);
        v_folder := coalesce(nullif(btrim(src.root), ''), src.fallback);
        v_folder := CASE WHEN rtrim(v_folder, '/') = '' THEN '/' ELSE rtrim(v_folder, '/') END;
        v_section := NULL;
        v_name := src.name;
        IF (SELECT count(*) FROM linkable_plex_sections s
            WHERE s.kind = src.kind
              AND NOT EXISTS (SELECT FROM defined_plex_sections d WHERE d.library = s.library)) = 1
        THEN
            SELECT jsonb_build_object('source', s.source, 'machine', s.machine,
                                      'section', s.section, 'kind', s.kind),
                   coalesce(nullif(left(btrim(regexp_replace(s.observed_name, '[[:cntrl:]]', '', 'g')),
                                        160), ''), src.name)
            INTO v_section, v_name
            FROM linkable_plex_sections s
            WHERE s.kind = src.kind
              AND NOT EXISTS (SELECT FROM defined_plex_sections d WHERE d.library = s.library);
        END IF;
        INSERT INTO defined_libraries (creation_key, definition)
        VALUES (src.creation_key,
                jsonb_build_object(
                    'kind', src.kind,
                    'choices', jsonb_build_object('displayName', v_name, 'mode', 'catalog',
                                                  'manager', NULL, 'profile', NULL,
                                                  'visible', true),
                    'destinations', jsonb_build_array(
                        jsonb_build_object('root', v_folder, 'relative', '')))
                || CASE WHEN v_section IS NULL THEN '{}'::jsonb
                        ELSE jsonb_build_object('plexSource', v_section) END)
        RETURNING id INTO v_lib;
        PERFORM pg_advisory_xact_lock(85011534597708);
        INSERT INTO events (kind, subject_type, subject_id, actor, body)
        VALUES ('library_created', 'library', v_lib, 'upgrade:0067',
                jsonb_build_object('kind', src.kind, 'revision', 1));
        IF src.kind = 'music' THEN
            UPDATE music_artists SET library_id = v_lib, root = v_folder;
        ELSE
            UPDATE home_movies SET library_id = v_lib, root = v_folder;
        END IF;
        IF src.last_scan_at IS NOT NULL THEN
            INSERT INTO library_scans (library_id, folders, ok, last_scan_at, last_ok_at, took_ms,
                                       error, counts)
            VALUES (v_lib, ARRAY[src.root], src.ok, src.last_scan_at, src.last_ok_at, src.took_ms,
                    src.error, coalesce(src.counts, '{}'));
        END IF;
    END LOOP;
END $$;

ALTER TABLE music_artists
    ALTER COLUMN library_id SET NOT NULL,
    ALTER COLUMN root SET NOT NULL,
    DROP CONSTRAINT music_artists_folder_key,
    ADD CONSTRAINT music_artists_library_folder UNIQUE (library_id, root, folder);
ALTER TABLE home_movies
    ALTER COLUMN library_id SET NOT NULL,
    ALTER COLUMN root SET NOT NULL,
    DROP CONSTRAINT home_movies_path_key,
    ADD CONSTRAINT home_movies_library_path UNIQUE (library_id, root, path);
CREATE INDEX home_movies_library ON home_movies (library_id);

-- Each library keeps its scans now.
DROP TABLE music_scan;
DROP TABLE home_movie_scan;

-- Down script of 0067 (library types): the schema and the rows as the migrations before it left
-- them, right after the upgrade. Stop Singularr first, then run this file as the migration owner,
-- the owner of the database's tables (`-U singularr` on a standard installation):
--
--   psql -v ON_ERROR_STOP=1 -U singularr -f server/rollback/0067_library_types.sql
--
-- It holds its own BEGIN and COMMIT: however it is run, it changes nothing unless every
-- statement succeeds. It refuses, and changes nothing, unless 67 is the last migration applied
-- and the data is what the upgrade made: at most one music and one home video library, each made
-- by 0067 (or at the first start for its mount, `mount:<kind>`), never edited or archived, with
-- its one folder; every artist and every recording in one of them under that folder; no other
-- music, home video or other video library. The libraries' scans become `music_scan` and
-- `home_movie_scan` again (the root as the scan read it), owned by the owner of `music_artists`
-- whoever runs the file; the libraries and the events that journaled their creation are deleted,
-- and the unique keys, views and kind check of 0003, 0052 and 0053 come back.
BEGIN;
LOCK TABLE _sqlx_migrations, defined_libraries, defined_library_revisions, music_artists,
           home_movies, library_scans IN ACCESS EXCLUSIVE MODE;

DO $$
DECLARE
    v_installed timestamptz;
BEGIN
    SELECT installed_on INTO v_installed FROM _sqlx_migrations
    WHERE version = 67 AND success AND description = 'library types';
    IF v_installed IS NULL THEN
        RAISE EXCEPTION 'the down script of 0067 refuses: migration 67 (library types) is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 67 OR (version <> 67 AND installed_on >= v_installed)) THEN
        RAISE EXCEPTION 'the down script of 0067 refuses: a migration was applied after 67';
    END IF;
    IF EXISTS (SELECT FROM defined_libraries d
               WHERE d.definition->>'kind' NOT IN ('movie', 'show')
                 AND (d.creation_key IS NULL
                      OR (d.definition->>'kind', d.creation_key) NOT IN (
                             ('music', 'upgrade:0067:music'), ('music', 'mount:music'),
                             ('homevideo', 'upgrade:0067:homevideo'),
                             ('homevideo', 'mount:homevideo'))
                      OR d.archived OR d.revision <> 1
                      OR jsonb_array_length(d.definition->'destinations') <> 1))
       OR (SELECT count(*) FROM defined_libraries WHERE definition->>'kind' = 'music') > 1
       OR (SELECT count(*) FROM defined_libraries WHERE definition->>'kind' = 'homevideo') > 1
    THEN
        RAISE EXCEPTION 'the down script of 0067 refuses: a music, home video or other video library was added, edited or archived after the upgrade';
    END IF;
    -- Each library's one folder, as `catalog::folders::folder_path` makes it.
    CREATE TEMP TABLE pg_temp.down_0067_folders ON COMMIT DROP AS
    SELECT d.id, d.definition->>'kind' AS kind,
           CASE WHEN x->>'relative' = '' THEN r.t
                WHEN r.t = '/' THEN '/' || (x->>'relative')
                ELSE r.t || '/' || (x->>'relative') END AS folder
    FROM defined_libraries d
    CROSS JOIN LATERAL jsonb_array_elements(d.definition->'destinations') x
    CROSS JOIN LATERAL (SELECT CASE WHEN rtrim(x->>'root', '/') = '' THEN '/'
                                    ELSE rtrim(x->>'root', '/') END AS t) r
    WHERE d.definition->>'kind' IN ('music', 'homevideo');
    IF EXISTS (SELECT FROM music_artists a
               WHERE NOT EXISTS (SELECT FROM pg_temp.down_0067_folders f
                                 WHERE f.kind = 'music' AND f.id = a.library_id
                                   AND f.folder = a.root))
       OR EXISTS (SELECT FROM home_movies h
                  WHERE NOT EXISTS (SELECT FROM pg_temp.down_0067_folders f
                                    WHERE f.kind = 'homevideo' AND f.id = h.library_id
                                      AND f.folder = h.root))
       OR EXISTS (SELECT FROM library_scans s
                  WHERE NOT EXISTS (SELECT FROM pg_temp.down_0067_folders f
                                    WHERE f.id = s.library_id))
    THEN
        RAISE EXCEPTION 'the down script of 0067 refuses: an artist, a recording or a scan is outside the libraries the upgrade made';
    END IF;
    IF EXISTS (SELECT folder FROM music_artists GROUP BY folder HAVING count(*) > 1)
       OR EXISTS (SELECT path FROM home_movies GROUP BY path HAVING count(*) > 1)
    THEN
        RAISE EXCEPTION 'the down script of 0067 refuses: an artist folder or a recording path appears twice';
    END IF;
END $$;

-- The one-row scan states of 0003, from the libraries' last scans.
CREATE TABLE music_scan (
    id           smallint PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    root         text NOT NULL,
    ok           boolean NOT NULL,
    last_scan_at timestamptz NOT NULL,
    last_ok_at   timestamptz,
    took_ms      bigint,
    error        text,
    counts       jsonb NOT NULL DEFAULT '{}'
);
CREATE TABLE home_movie_scan (
    id           smallint PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    root         text NOT NULL,
    ok           boolean NOT NULL,
    last_scan_at timestamptz NOT NULL,
    last_ok_at   timestamptz,
    took_ms      bigint,
    error        text,
    counts       jsonb NOT NULL DEFAULT '{}'
);
-- Both belong to the owner of the other music and recording tables, as 0003 made them: the
-- earlier version reads and writes them as that role, whoever runs this file.
DO $$
DECLARE
    v_owner text := (SELECT pg_get_userbyid(relowner) FROM pg_class
                     WHERE oid = 'music_artists'::regclass);
BEGIN
    EXECUTE format('ALTER TABLE music_scan OWNER TO %I', v_owner);
    EXECUTE format('ALTER TABLE home_movie_scan OWNER TO %I', v_owner);
END $$;
INSERT INTO music_scan (id, root, ok, last_scan_at, last_ok_at, took_ms, error, counts)
SELECT 1, s.folders[1], s.ok, s.last_scan_at, s.last_ok_at, s.took_ms, s.error, s.counts
FROM library_scans s JOIN defined_libraries d ON d.id = s.library_id
WHERE d.definition->>'kind' = 'music';
INSERT INTO home_movie_scan (id, root, ok, last_scan_at, last_ok_at, took_ms, error, counts)
SELECT 1, s.folders[1], s.ok, s.last_scan_at, s.last_ok_at, s.took_ms, s.error, s.counts
FROM library_scans s JOIN defined_libraries d ON d.id = s.library_id
WHERE d.definition->>'kind' = 'homevideo';
DROP TABLE library_scans;

-- The rows without their library: unique by folder and by path again.
DROP INDEX home_movies_library;
ALTER TABLE music_artists
    DROP CONSTRAINT music_artists_library_folder,
    DROP COLUMN library_id,
    DROP COLUMN root,
    ADD CONSTRAINT music_artists_folder_key UNIQUE (folder);
ALTER TABLE home_movies
    DROP CONSTRAINT home_movies_library_path,
    DROP COLUMN library_id,
    DROP COLUMN root,
    ADD CONSTRAINT home_movies_path_key UNIQUE (path);

-- The libraries the upgrade made, their revisions and the events that journaled them.
DELETE FROM events
WHERE kind = 'library_created' AND subject_type = 'library'
  AND subject_id IN (SELECT id FROM defined_libraries
                     WHERE definition->>'kind' NOT IN ('movie', 'show'));
DELETE FROM defined_library_revisions
WHERE library_id IN (SELECT id FROM defined_libraries
                     WHERE definition->>'kind' NOT IN ('movie', 'show'));
DELETE FROM defined_libraries WHERE definition->>'kind' NOT IN ('movie', 'show');

-- The views of 0053 and the kind check of 0052.
CREATE OR REPLACE VIEW linkable_plex_sections AS
SELECT s.* FROM owner_library_sections s JOIN engine_state e ON e.engine=s.source AND e.kind='plex';
CREATE OR REPLACE VIEW defined_plex_sections AS
SELECT d.id, s.library, s.source, s.section, s.kind
FROM defined_libraries d JOIN linkable_plex_sections s
  ON d.definition->'plexSource' = jsonb_build_object(
      'source', s.source, 'machine', s.machine, 'section', s.section, 'kind', s.kind)
  AND d.definition->>'kind' = s.kind
WHERE NOT d.archived;
ALTER TABLE defined_libraries
    DROP CONSTRAINT defined_library_kind,
    ADD CONSTRAINT defined_libraries_definition_check CHECK (definition->>'kind' IN ('movie','show'));

DELETE FROM _sqlx_migrations WHERE version = 67;
COMMIT;

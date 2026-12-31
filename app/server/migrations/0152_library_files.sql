-- Singularr reads the folders of the movie and show libraries it manages itself (#727). Until now
-- a media server's listing said which files such a library holds and what is in them.
SET LOCAL lock_timeout = '5s';

-- What a library's items are numbered by: a show, or a movie in one edition. The number is the item
-- a file belongs to (`copies.engine_title_id`, `title_server.rating_key`).
CREATE TABLE library_items (
    id         bigserial PRIMARY KEY,
    library_id text NOT NULL REFERENCES defined_libraries (id),
    -- The title's id and the edition: `tmdb:603/extended`.
    key        text NOT NULL,
    UNIQUE (library_id, key)
);

-- The folder that names a title, or a file at the library's top: which title it is, and how that
-- is known. `owner`: somebody said it, a title or none; no reading changes that.
CREATE TABLE library_folders (
    library_id text NOT NULL REFERENCES defined_libraries (id),
    folder     text NOT NULL,
    tmdb_id    bigint,
    tvdb_id    bigint,
    imdb_id    text,
    title      text,
    year       integer,
    -- `import`: an import of Singularr's own; `id` and `name`: the folder's or a file's name;
    -- `manager`: Radarr or Sonarr; `catalog`: the catalog held the file before; `search`: TMDB.
    named_by   text CHECK (named_by IN ('owner', 'import', 'id', 'manager', 'name', 'catalog',
                                        'search')),
    -- Why it has no title.
    problem    text,
    -- When TMDB was last asked for one.
    asked_at   timestamptz,
    set_by     text,
    changed_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (library_id, folder),
    CHECK (named_by IS NULL OR named_by = 'owner' OR tmdb_id IS NOT NULL OR tvdb_id IS NOT NULL
           OR imdb_id IS NOT NULL)
);

-- Every video in those folders, by its path as Singularr sees it.
CREATE TABLE library_files (
    id          bigserial PRIMARY KEY,
    library_id  text NOT NULL REFERENCES defined_libraries (id),
    path        text NOT NULL,
    folder      text NOT NULL,
    size_bytes  bigint NOT NULL,
    modified_at timestamptz NOT NULL,
    -- The file's inode: a file that got another name is still the same one.
    inode       text,
    season      integer,
    episodes    integer[] NOT NULL DEFAULT '{}',
    air_date    date,
    -- The edition its name gives (`{edition-Extended}`).
    edition     text,
    -- The subtitle files beside it.
    subtitles   jsonb NOT NULL DEFAULT '[]',
    -- What is in it (`catalog::reading::facts::Facts`), and which version of the reader read it; 0:
    -- not read since it changed. `problem`: why it could not be read.
    facts       jsonb,
    reader      integer NOT NULL DEFAULT 0,
    tried_at    timestamptz,
    problem     text,
    added_at    timestamptz NOT NULL DEFAULT now(),
    UNIQUE (library_id, path)
);
-- The library's folders themselves. The same folder on the same disk may lose every file; a folder
-- that is another one now, as when its share is not mounted, may not.
CREATE TABLE library_places (
    library_id text NOT NULL REFERENCES defined_libraries (id),
    folder     text NOT NULL,
    -- Its device and inode at the last complete reading.
    inode      text,
    read_at    timestamptz,
    -- The same of the folder whose listing was refused: accepting it makes it `inode`.
    refused    text,
    PRIMARY KEY (library_id, folder)
);

CREATE INDEX library_files_folder ON library_files (library_id, folder);
CREATE INDEX library_files_unread ON library_files (library_id, id) WHERE reader = 0;

CREATE INDEX native_import_files_destination ON native_import_files (destination)
    WHERE destination IS NOT NULL;

-- The section of a media server a library is linked to: what plays its files and who watched them.
CREATE VIEW linked_server_sections AS
SELECT d.id, s.library, s.source, s.section, s.kind
FROM defined_libraries d JOIN linkable_plex_sections s
  ON d.definition->'plexSource' = jsonb_build_object(
      'source', s.source, 'machine', s.machine, 'section', s.section, 'kind', s.kind)
  AND s.kind = CASE d.definition->>'kind' WHEN 'video' THEN 'homevideo' ELSE d.definition->>'kind' END
WHERE NOT d.archived;

-- Where a library's files are listed: Singularr's own reading once its first one is complete (its
-- row in `libraries` has the library's own id), before that the linked section of a media server.
CREATE OR REPLACE VIEW defined_plex_sections AS
SELECT d.id, l.id AS library, l.integration AS source, l.section_key AS section, l.kind
FROM defined_libraries d JOIN libraries l ON l.id = d.id AND l.integration = 'singularr'
WHERE NOT d.archived AND d.definition->'choices'->>'mode' = 'native'
UNION ALL
SELECT s.id, s.library, s.source, s.section, s.kind
FROM linked_server_sections s
WHERE NOT EXISTS (
    SELECT FROM defined_libraries d JOIN libraries l ON l.id = d.id AND l.integration = 'singularr'
    WHERE d.id = s.id AND d.definition->'choices'->>'mode' = 'native');

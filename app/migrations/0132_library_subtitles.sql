-- Text subtitles Singularr writes beside the videos of its libraries (#660): which video each
-- belongs to, where it came from and what became of it. A file whose content is not the one
-- recorded here is not Singularr's, and is neither replaced nor removed.
CREATE TABLE library_subtitles (
    id            bigserial PRIMARY KEY,
    library_id    text NOT NULL,
    kind          text NOT NULL CHECK (kind IN ('movie', 'show')),
    tmdb_id       bigint NOT NULL,
    title         text NOT NULL,
    season        integer,
    episodes      integer[] NOT NULL DEFAULT '{}',
    edition       text,
    -- The video, and the subtitle's own path beside it. NULL: left out before it had them.
    video         text,
    video_bytes   bigint,
    path          text,
    -- `en`, or `pt-BR`. NULL: its name says none.
    language      text,
    forced        boolean NOT NULL DEFAULT false,
    sdh           boolean NOT NULL DEFAULT false,
    source        text NOT NULL CHECK (source IN ('download')),
    -- The file's own name in the download, and the release it came with.
    origin        text NOT NULL,
    release       text NOT NULL,
    -- It came with the file this video replaced.
    carried       boolean NOT NULL DEFAULT false,
    import_id     bigint REFERENCES native_imports (id),
    bytes         bigint,
    sha256        text,
    -- Kept until it is written, and while the video it was taken from can come back.
    content       bytea,
    -- What Singularr wrote under this name before: the only content it replaces.
    replaces      jsonb,
    -- `aside`: in the recovery folder with its deleted video.
    state         text NOT NULL
                  CHECK (state IN ('waiting', 'written', 'left_out', 'removing', 'removed', 'aside')),
    problem       text,
    act_id        bigint REFERENCES acts (id),
    -- The one that took its name, the replacement that took its video, the deletion that took both.
    superseded_by bigint REFERENCES library_subtitles (id),
    replacement   bigint REFERENCES native_replacements (act_id),
    change_id     text REFERENCES native_file_changes (id),
    created_at    timestamptz NOT NULL DEFAULT now(),
    settled_at    timestamptz,
    CHECK (state = 'left_out' OR (video IS NOT NULL AND path IS NOT NULL AND sha256 IS NOT NULL))
);
-- One subtitle a name.
CREATE UNIQUE INDEX library_subtitles_path ON library_subtitles (path)
    WHERE state IN ('waiting', 'written', 'removing');
CREATE INDEX library_subtitles_video ON library_subtitles (video);
CREATE INDEX library_subtitles_import ON library_subtitles (import_id);
CREATE INDEX library_subtitles_due ON library_subtitles (id) WHERE state IN ('waiting', 'removing');

-- When the last of an import's placed files was looked at for subtitles. What was placed before
-- is not looked at.
ALTER TABLE native_imports ADD COLUMN subtitles_at timestamptz;
UPDATE native_imports i SET subtitles_at = now()
 WHERE EXISTS (SELECT FROM native_import_files f WHERE f.import_id = i.id AND f.placed_at IS NOT NULL);

-- When the subtitles followed a replacement, and its way back.
ALTER TABLE native_replacements
    ADD COLUMN subtitles_at      timestamptz,
    ADD COLUMN subtitles_back_at timestamptz;

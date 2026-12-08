-- Native import (GitHub #13, `docs/import-design.md`): a finished download a confirmed grab
-- names, taken into the Native library the grab was for. Part 1 records the import, examines the
-- download, matches its files, decides each against the library and names where it would go,
-- and writes nothing outside the database. The placement and media server columns are used from
-- parts 2 and 3.

-- lifecycle ----------------------------------------------------------------------------------
-- Where a client says a download's content is (qBittorrent's `content_path`, SABnzbd's
-- `storage`): a torrent's folder, or its file when it has one; for a torrent of several files
-- without a folder of its own, its save folder; a usenet job's folder, which the client's sorting
-- may share with other jobs. Absent where the client does not say. The import reads the
-- download's files there, and holds when the path is not the download's own: equal to a
-- torrent's save folder, shared with another download, or overlapping its library.
ALTER TABLE downloads ADD COLUMN content_path text;

-- acquire ------------------------------------------------------------------------------------
-- When the client added the download a grab names, as the first listing that read it
-- (qBittorrent's `added_on`): the grab is this instance of its download. A download removed and
-- added again under the same hash is not the grab's: its import holds. Not read for a usenet job,
-- which SABnzbd's id names alone. Null until a listing reads it: a grab listed before this column,
-- or by a listing that read no time, gets it from the next listing that reads one.
ALTER TABLE native_grabs ADD COLUMN download_added_at timestamptz;

-- import -------------------------------------------------------------------------------------
-- One import per grab act, written with the grab's facts in one transaction. `state` is the
-- step it stands at, or how it closed. An open import may wait: a stable class, the reason in
-- product words and since when; each pass reads the condition again. `revision` grows with
-- every write: a step reads, then writes by compare and set on it.
CREATE TABLE native_imports (
    id               bigserial PRIMARY KEY,
    -- The grab's act. Null for a manual import of a download no grab names (part 6).
    grab_act_id      bigint UNIQUE REFERENCES acts (id),
    client           text NOT NULL,
    download_id      text NOT NULL,
    library_id       text NOT NULL,
    library_revision bigint NOT NULL,
    kind             text NOT NULL CHECK (kind IN ('movie', 'show')),
    tmdb_id          bigint NOT NULL,
    title_id         bigint,
    title            text NOT NULL,
    year             integer,
    season           integer,
    episodes         integer[] NOT NULL DEFAULT '{}',
    -- The cut the grab asked for, as written.
    edition          text,
    profile          text NOT NULL,
    -- The request and the portal intent the import serves (#14).
    request_id       bigint,
    intent_id        bigint,
    -- The grab's release name: an obfuscated file is read through it.
    release          text NOT NULL,
    protocol         text NOT NULL CHECK (protocol IN ('torrent', 'usenet')),
    -- The download's content as the client listed it, and its size.
    content_path     text,
    size_bytes       bigint,
    -- The download's save folder as the client listed it when the import was made: a torrent's
    -- content there is no folder of its own, also once the client lists it no more.
    save_path        text,
    state            text NOT NULL DEFAULT 'found' CHECK (state IN (
                         'found', 'examined', 'unmatched', 'matched', 'decided', 'named',
                         'placing', 'placed', 'in_server',
                         'imported', 'not_needed', 'refused', 'failed', 'cancelled')),
    wait_class       text,
    wait_reason      text,
    waiting_since    timestamptz,
    -- Who matched it by hand (part 6).
    matched_by       text,
    revision         bigint NOT NULL DEFAULT 1,
    created_at       timestamptz NOT NULL DEFAULT now(),
    updated_at       timestamptz NOT NULL DEFAULT now(),
    -- When a pass last looked at it: a pass takes the open imports looked at longest ago.
    looked_at        timestamptz,
    -- No pass looks at it before then: a wait that seldom changes (an upgrade held, a current
    -- file unknown) is read again later. Cleared by a change of its library, Retry and Use
    -- current settings.
    next_look_at     timestamptz,
    -- The owner's last Retry: another is refused for a moment.
    retried_at       timestamptz,
    closed_at        timestamptz,
    -- Why it closed, in product words.
    closed_why       text,
    CHECK ((state IN ('imported', 'not_needed', 'refused', 'failed', 'cancelled'))
           = (closed_at IS NOT NULL)),
    CHECK ((wait_class IS NULL) = (wait_reason IS NULL))
);
CREATE INDEX native_imports_open ON native_imports (looked_at NULLS FIRST, id)
    WHERE closed_at IS NULL;
CREATE INDEX native_imports_download ON native_imports (client, download_id);

-- A new revision of a library (its definition changed, or it was archived or restored): its open
-- imports are looked at by the next pass.
CREATE FUNCTION native_imports_library_changed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE native_imports SET next_look_at = NULL
     WHERE library_id = NEW.id AND closed_at IS NULL AND next_look_at IS NOT NULL;
    RETURN NULL;
END $$;
CREATE TRIGGER native_imports_library_changed AFTER UPDATE ON defined_libraries
    FOR EACH ROW WHEN (OLD.revision IS DISTINCT FROM NEW.revision)
    EXECUTE FUNCTION native_imports_library_changed();

-- Each file of an import's download, in the order the examination listed them. A file that is not
-- one to import is `skipped` with why; the others move through the steps. The confirmed rows are
-- the Native library's record of the files it placed (part 2).
CREATE TABLE native_import_files (
    import_id     bigint NOT NULL REFERENCES native_imports (id) ON DELETE CASCADE,
    ordinal       integer NOT NULL,
    -- Below the download's content, `/` between parts; the file's name for a download of one file.
    relative      text NOT NULL,
    -- The path as the workspace sees it.
    source        text NOT NULL,
    size_bytes    bigint,
    -- Read from the file's one open handle: device, inode, length and modification time; the
    -- sampled print (sixteen blocks of 1 MiB, the processing controller's).
    version       text,
    print         text,
    -- How many names the file had when it was read (its link count): another name for it, a
    -- seeding tool's or a library's hard link, is no change of the file.
    links         integer,
    -- The whole content, bytes and SHA-256, read at placement (part 2).
    content       jsonb,
    kind          text NOT NULL CHECK (kind IN ('video', 'sample', 'extra', 'subtitle', 'archive',
                      'disc', 'executable', 'incomplete', 'other', 'link', 'special')),
    probe         jsonb,
    -- The match: the season and episodes, the cut, and how.
    season        integer,
    episodes      integer[] NOT NULL DEFAULT '{}',
    cut           text,
    cut_label     text,
    matched_by    text,
    -- The decision: its outcome, score and parts, the lane, its basis, and for a replacement the
    -- current file's path, size, version and print.
    decision      jsonb,
    -- Where the file would go, and the convention and facts its name was rendered from.
    destination   text,
    convention    jsonb,
    state         text NOT NULL CHECK (state IN ('listed', 'examined', 'matched', 'unmatched',
                      'decided', 'named', 'placing', 'placed', 'in_server', 'skipped',
                      'not_needed', 'refused')),
    reason        text,
    -- The owner's confirmation of a file the decision did not accept (part 6).
    confirmed_by  text,
    -- The placement intent, its act and the worker's receipt (part 2).
    placement     jsonb,
    act_id        bigint REFERENCES acts (id),
    receipt       jsonb,
    placed_at     timestamptz,
    -- The media server's item, part and edition of the placed file (part 3).
    plex_item     text,
    plex_part     text,
    plex_edition  text,
    in_server_at  timestamptz,
    updated_at    timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (import_id, ordinal)
);

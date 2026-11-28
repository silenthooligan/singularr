-- The guide catalog. A guide publishes files for Radarr and Sonarr: custom formats, format groups,
-- quality profiles, size tables and naming templates. A source is a place that holds such files
-- in the TRaSH layout: a GitHub repository at a commit, or a folder. The catalog job lists a
-- source, fetches the files it lacks and writes the items of one revision here. An item is read
-- as it stands. Nothing in these tables changes a quality profile, a list or a naming convention.

-- A source and the revision its catalog is at.
CREATE TABLE guide_sources (
    -- 'trash'.
    id          text PRIMARY KEY,
    -- 'TRaSH Guides'.
    label       text NOT NULL,
    kind        text NOT NULL CHECK (kind IN ('github', 'folder')),
    -- A repository and a branch ('TRaSH-Guides/Guides@master'), or the folder.
    location    text NOT NULL,
    -- The commit the items are of. A folder: the SHA-256 of its listing.
    revision    text,
    -- The commit's date.
    revised_at  timestamptz,
    -- Of the last answer about the branch: the next question carries it.
    etag        text,
    -- The source's LICENSE file at that revision.
    license     text,
    -- The last pass that reached the source, whether or not anything changed.
    checked_at  timestamptz,
    -- The last pass that added, changed or removed an item.
    changed_at  timestamptz,
    -- Why the last pass failed. NULL after a pass that did not.
    last_error  text,
    -- The passes that failed since the last one that did not: the wait before the next pass
    -- grows with it.
    failures    integer NOT NULL DEFAULT 0,
    -- A revision whose own files failed a pass: a metadata.json that drops a kind, two files of
    -- one key, no item that reads, a limit. Beside it the version of the readers that failed.
    -- A pass of the same readers stops after asking for the revision while the source is there.
    failed_revision text,
    failed_readers  integer,
    -- The version of the readers that wrote the items (guides::READERS). A build of another
    -- version reads the stored texts again at its start and takes its next pass in full.
    readers     integer,
    -- The keys of metadata.json the last pass did not know: an app, a kind. What they name is
    -- not read. NULL: none.
    unread      text
);

-- Every file ever fetched, by the git blob id of its bytes. A pass fetches only the blobs this
-- table lacks. No row is changed or removed. An item made from a guide file names the blob it
-- was made from. A later comparison needs that body after the guide moved on.
CREATE TABLE guide_blobs (
    sha         text PRIMARY KEY CHECK (sha ~ '^[0-9a-f]{40}$'),
    body        text NOT NULL,
    bytes       integer NOT NULL CHECK (bytes >= 0),
    fetched_at  timestamptz NOT NULL DEFAULT now()
);

-- The items of a source's revision: one row per file read. A pass replaces a source's rows by
-- those of the new listing in one transaction.
CREATE TABLE guide_items (
    source      text NOT NULL REFERENCES guide_sources (id) ON DELETE CASCADE,
    -- 'radarr', 'sonarr'. 'shared' for a description: it serves both.
    app         text NOT NULL CHECK (app IN ('radarr', 'sonarr', 'shared')),
    kind        text NOT NULL CHECK (kind IN ('custom_format', 'format_group', 'quality_profile',
                    'profile_group', 'size_table', 'naming', 'conflicts', 'description')),
    -- The file's trash_id. A file without one that reads: the token of its path, a tilde and
    -- twenty hexadecimal digits of the path's SHA-1. One plain segment of an address either way.
    key         text NOT NULL,
    name        text NOT NULL,
    -- The file's path in the guide. Of a file whose name is not read: the path as a page shows
    -- it, a character nobody sees written out, 1,024 characters at most.
    path        text NOT NULL,
    -- The git blob id of the file's bytes. NULL: no text of the file is held. Its name was
    -- not read, it is over the limit of one file, or its bytes are no text. Such an item has
    -- its reason.
    blob        text REFERENCES guide_blobs (sha),
    -- The revision at which this installation first held this blob for this item.
    revision    text NOT NULL,
    -- Why the file does not read as its kind. NULL for a file that reads.
    problem     text,
    PRIMARY KEY (source, app, kind, key),
    CHECK (blob IS NOT NULL OR problem IS NOT NULL)
);
CREATE INDEX guide_items_blob ON guide_items (blob);

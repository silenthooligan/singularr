-- What one title has of its own in a Native library (#657): a quality profile in place of the
-- library's, and the library folder its new title folder is made in. A movie in 4K beside an HD
-- library, for example. No row: the title follows the library.
SET LOCAL lock_timeout = '5s';

CREATE TABLE native_title_profiles (
    library_id      text NOT NULL REFERENCES defined_libraries (id),
    kind            text NOT NULL CHECK (kind IN ('movie', 'show')),
    tmdb_id         bigint NOT NULL CHECK (tmdb_id > 0),
    -- A quality profile's id. NULL: the library's.
    profile         text CHECK (profile <> ''),
    -- One of the library's destinations, as its definition writes it. NULL: the first with room.
    folder_root     text CHECK (folder_root <> ''),
    folder_relative text,
    -- Who set it, as the journal names them, and when.
    set_by          text NOT NULL CHECK (set_by <> ''),
    set_at          timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (library_id, kind, tmdb_id),
    CONSTRAINT native_title_profiles_folder CHECK ((folder_root IS NULL) = (folder_relative IS NULL)),
    CONSTRAINT native_title_profiles_any CHECK (profile IS NOT NULL OR folder_root IS NOT NULL)
);

-- What a move of monitoring changed of them, for its undo. NULL: a move made before this.
ALTER TABLE monitoring_transfers
    ADD COLUMN before_titles jsonb,
    ADD COLUMN after_titles  jsonb;

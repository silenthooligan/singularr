-- How an import gets its files into the library, and imports of files no download client brought.
ALTER TABLE native_imports
    -- What the owner chose for this import; null: its library's.
    ADD COLUMN method   text CHECK (method IN ('copy', 'hardlink', 'symlink', 'move')),
    -- The files of its folder it takes, below `content_path`; null: all of them.
    ADD COLUMN picked   text[],
    -- The owner who started it and takes what its files' names say they are.
    ADD COLUMN by_names text,
    -- Where the owner's files came from, for names that do not say.
    ADD COLUMN origin   text CHECK (origin IN ('bluray', 'dvd', 'web', 'tv')),
    DROP CONSTRAINT native_imports_protocol_check,
    -- `folder`: files of a folder the owner chose. `client` is `folder` too, and `download_id` the
    -- path of its first file, so one file is in one open import.
    ADD CONSTRAINT native_imports_protocol_check
        CHECK (protocol IN ('torrent', 'usenet', 'folder'));

-- Where a library's file leads, when it is a link: the file it names is not the library's to lose.
ALTER TABLE library_files ADD COLUMN link text;
CREATE INDEX library_files_link ON library_files (link) WHERE link IS NOT NULL;

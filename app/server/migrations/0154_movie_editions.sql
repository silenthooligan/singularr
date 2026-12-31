-- The editions of a movie a library managed here wants (#732), each missing, searched and upgraded
-- by itself. No row: any edition will do.
SET LOCAL lock_timeout = '5s';

CREATE TABLE native_title_editions (
    library_id text NOT NULL REFERENCES defined_libraries (id),
    tmdb_id    bigint NOT NULL CHECK (tmdb_id > 0),
    -- A key of the edition list, or `other:<slug>` for one the list does not know.
    key        text NOT NULL CHECK (key <> ''),
    label      text NOT NULL CHECK (label <> ''),
    -- Who set it, as the journal names them, and when.
    set_by     text NOT NULL CHECK (set_by <> ''),
    set_at     timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (library_id, tmdb_id, key)
);

-- One search per edition. NULL: any edition of a movie, and every episode.
ALTER TABLE native_search_checks
    ADD COLUMN edition       text,
    ADD COLUMN edition_label text,
    DROP CONSTRAINT native_search_checks_scope,
    ADD CONSTRAINT native_search_checks_scope
        UNIQUE NULLS NOT DISTINCT (library_id, tmdb_id, season, episode, edition),
    ADD CONSTRAINT native_search_checks_edition
        CHECK ((edition IS NULL) = (edition_label IS NULL) AND (edition IS NULL OR season IS NULL));

-- The number a title goes by when it is not the one its manager, its server or its folder says
-- (#794): TMDB's under another id, or, for a show TMDB has no record of, TVDB's or TVmaze's in a
-- range of their own (`singularr_sdk::numbers`).
SET LOCAL lock_timeout = '5s';

CREATE TABLE title_numbers (
    kind     text NOT NULL CHECK (kind IN ('movie', 'show')),
    -- What the title is known by elsewhere: `tvdb:345246`, or the number it had: `tmdb:12345`.
    known    text NOT NULL CHECK (known ~ '^(tvdb|tmdb):[1-9][0-9]{0,15}$'),
    -- NULL: asked, and no source has a record that proves to be its own.
    number   bigint CHECK (number > 0),
    -- What found it: an id, the name, another source, or the owner.
    found_by text CHECK (found_by <> ''),
    asked_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (kind, known),
    CHECK ((number IS NULL) = (found_by IS NULL))
);

-- TMDB has no such record any more. The last one it gave stays in `body`.
ALTER TABLE metadata_cache ADD COLUMN gone_at timestamptz;

-- Since when the record of a title is missing where it is read.
ALTER TABLE title_reads ADD COLUMN lost_at timestamptz;

-- Titles a library managed here adds by itself from lists (#712): the missing parts of its
-- collections, TMDB's lists, public lists. No row in title_lists means off.
CREATE TABLE title_lists (
    library_id  text PRIMARY KEY REFERENCES defined_libraries (id),
    -- trial: what would be added, and nothing added.
    mode        text NOT NULL CHECK (mode IN ('off', 'trial', 'on')),
    -- Titles added in any 24 hours.
    daily_limit integer NOT NULL CHECK (daily_limit BETWEEN 1 AND 100),
    revision    bigint NOT NULL DEFAULT 1,
    changed_by  text NOT NULL,
    changed_at  timestamptz NOT NULL DEFAULT now(),
    passed_at   timestamptz,
    problem     text
);

CREATE TABLE title_list_sources (
    id           bigserial PRIMARY KEY,
    library_id   text NOT NULL REFERENCES title_lists (library_id) ON DELETE CASCADE,
    position     integer NOT NULL,
    -- collections, the key of a TMDB list, or the address of a public list.
    source       text NOT NULL CHECK (length(source) BETWEEN 1 AND 400),
    name         text NOT NULL,
    -- TMDB's rating, 0 to 10, and its votes. NULL: any.
    least_rating integer CHECK (least_rating BETWEEN 1 AND 9),
    least_votes  integer CHECK (least_votes BETWEEN 1 AND 1000000),
    read_at      timestamptz,
    due_at       timestamptz NOT NULL DEFAULT now(),
    problem      text,
    UNIQUE (library_id, source)
);

-- What a list named when it was last read whole.
CREATE TABLE title_list_entries (
    source_id bigint NOT NULL REFERENCES title_list_sources (id) ON DELETE CASCADE,
    tmdb_id   bigint NOT NULL CHECK (tmdb_id > 0),
    position  integer NOT NULL,
    title     text NOT NULL,
    year      integer,
    rating    double precision,
    votes     bigint,
    PRIMARY KEY (source_id, tmdb_id)
);
CREATE INDEX title_list_entries_title ON title_list_entries (tmdb_id);

-- What was added, once for good: a title removed later does not come back by a list. added_at is
-- NULL while it could not be added; it is tried again after a day.
CREATE TABLE title_list_added (
    library_id text NOT NULL REFERENCES title_lists (library_id) ON DELETE CASCADE,
    kind       text NOT NULL CHECK (kind IN ('movie', 'show')),
    tmdb_id    bigint NOT NULL,
    title      text NOT NULL,
    year       integer,
    source     text NOT NULL,
    tried_at   timestamptz NOT NULL DEFAULT now(),
    added_at   timestamptz,
    problem    text,
    PRIMARY KEY (library_id, kind, tmdb_id)
);
CREATE INDEX title_list_added_at ON title_list_added (library_id, added_at DESC);

-- What no list adds, in any library.
CREATE TABLE title_exclusions (
    kind        text NOT NULL CHECK (kind IN ('movie', 'show')),
    tmdb_id     bigint NOT NULL CHECK (tmdb_id > 0),
    title       text NOT NULL,
    year        integer,
    excluded_by text NOT NULL,
    excluded_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (kind, tmdb_id)
);

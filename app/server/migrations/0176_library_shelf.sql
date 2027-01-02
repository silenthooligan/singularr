-- What an archived library takes out of the catalog, kept as it was until the library comes back:
-- each title with its tags, files, seasons, episodes and release records, and which plays,
-- requests and runs were its own.
CREATE TABLE shelved_titles (
    library_id text NOT NULL REFERENCES defined_libraries (id),
    -- The id it had in the catalog. Ids are never used twice, so it comes back under the same one.
    title_id   bigint NOT NULL,
    kind       text NOT NULL CHECK (kind IN ('movie', 'show')),
    tmdb_id    bigint NOT NULL,
    -- {"<table>": [rows]} and {"<table>": [ids]} for the rows that only point at the title.
    held       jsonb NOT NULL,
    shelved_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (library_id, title_id)
);

-- Where a library stands in the sidebar and whether it shows there. A library without a row comes
-- after those with one, and shows as its own settings say.
CREATE TABLE library_sidebar (
    library_id text PRIMARY KEY CHECK (library_id <> ''),
    position   integer NOT NULL CHECK (position >= 0),
    hidden     boolean NOT NULL
);

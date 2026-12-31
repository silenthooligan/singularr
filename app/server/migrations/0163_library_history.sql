-- What a reading of a library's folders found that Singularr did not do: files that came, went, got
-- another name or another content outside it, and what was there at a folder's first reading. One row
-- for a title's folder and season at each reading. The history lists them beside Singularr's own acts.
CREATE TABLE library_outside_changes (
    id          bigserial PRIMARY KEY,
    library_id  text NOT NULL REFERENCES defined_libraries (id) ON DELETE CASCADE,
    at          timestamptz NOT NULL DEFAULT now(),
    -- `read`: a folder of the library was read for the first time.
    what        text NOT NULL CHECK (what IN ('read', 'found', 'changed', 'renamed', 'gone')),
    -- The title's folder; of `read` the library's.
    folder      text NOT NULL,
    season      integer,
    -- The folder's title, kept for when the folder is gone.
    tmdb_id     bigint,
    title       text,
    year        integer,
    -- The first of them by name: `{name, to}`, `to` the new name of a renamed one.
    files       jsonb NOT NULL DEFAULT '[]',
    count       integer NOT NULL,
    bytes       bigint NOT NULL
);
CREATE INDEX library_outside_changes_newest ON library_outside_changes (at DESC);

-- An upgrade in a manager's history is two records, the import and the removal of what it replaced:
-- each is looked up from the other.
CREATE INDEX manager_history_title ON manager_history (manager, engine_title_id, at);

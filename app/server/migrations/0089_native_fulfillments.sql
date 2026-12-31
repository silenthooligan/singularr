-- Native import, part 3 (GitHub #13): an import closes `imported` once Plex lists each placed
-- file under the exact title, episodes and cut, and in the same transaction it writes one
-- fulfillment per request and scope it serves. The states past `placed` (`in_server`, `imported`)
-- and the file's Plex columns are 0063's: no check changes here.

-- That a request's title, or one of its episodes, is in Plex through an import: once per request
-- and scope. A retry, a second pass or a second import of the same scope finds the row and writes
-- nothing. `reference` is the request (`request:<id>`) or the portal intent (`intent:<id>`) the
-- grab served; `scope` is `movie`, or `s<season>e<episode>` for an episode.
CREATE TABLE native_fulfillments (
    reference  text NOT NULL CHECK (reference ~ '^(request|intent):[1-9][0-9]{0,18}$'),
    scope      text NOT NULL CHECK (scope ~ '^(movie|s[0-9]{1,4}e[0-9]{1,5})$'),
    import_id  bigint NOT NULL REFERENCES native_imports (id),
    ordinal    integer NOT NULL,
    at         timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (reference, scope)
);
CREATE INDEX native_fulfillments_import ON native_fulfillments (import_id);
-- A request's table: closed to PUBLIC, as the request family's are (0042, 0079).
REVOKE ALL ON native_fulfillments FROM PUBLIC;

-- The history of each manager (Radarr, Sonarr), as Singularr read it while the manager was there.
-- A manager takes its own history along when it is removed: these rows stay.
SET LOCAL lock_timeout = '5s';

CREATE TABLE manager_history (
    -- The integration id.
    manager         text NOT NULL,
    -- The manager's number of the record. A manager whose database was made anew counts from one
    -- again, so the time is part of the key.
    record_id       bigint NOT NULL,
    at              timestamptz NOT NULL,
    kind            text NOT NULL CHECK (kind IN ('movie', 'show')),
    -- As the manager names it: grabbed, downloadFolderImported, movieFileDeleted, ...
    event           text NOT NULL,
    -- The manager's number of the title, and which title it was. No reference to `titles`: a title
    -- that leaves the catalog and comes back is found again by its TMDB id.
    engine_title_id bigint,
    tmdb_id         bigint,
    title           text,
    year            integer,
    season          integer,
    episode         integer,
    episode_title   text,
    release         text,
    quality         text,
    release_group   text,
    size            bigint,
    indexer         text,
    reason          text,
    path            text,
    PRIMARY KEY (manager, record_id, at)
);

CREATE INDEX manager_history_newest ON manager_history (at DESC);

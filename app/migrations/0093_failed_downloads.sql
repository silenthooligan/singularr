-- Failed downloads of Native grabs (GitHub #12). A download its client lists as Failed on two
-- reads at least five minutes apart is recorded once: from then on its release is refused for the
-- title's scope (a movie and its cut, or one episode), the scope is no longer held by it, and one
-- automatic search of the scope may start again, three a day at most. Allow again lifts the
-- refusal and keeps the record. Connected libraries are their managers': nothing here reads them.

-- The first read of the downloads pass that listed a grab's download as Failed. A read that lists
-- it in another status clears it; the failure is recorded by a read five minutes after it.
ALTER TABLE native_grabs ADD COLUMN failed_seen_at timestamptz;

CREATE TABLE failed_releases (
    id            bigserial PRIMARY KEY,
    -- The grab whose download failed: one failure per grab, however many reads follow.
    act_id        bigint NOT NULL UNIQUE REFERENCES acts (id),
    -- The title's scope, as the grab's open key names it (`grab:<library>:<kind>-<tmdb>:<scope>`),
    -- and its parts as the grab recorded them.
    open_key      text NOT NULL,
    library_id    text NOT NULL,
    kind          text NOT NULL CHECK (kind IN ('movie', 'show')),
    tmdb_id       bigint NOT NULL,
    title_id      bigint,
    title         text NOT NULL,
    season        integer,
    episodes      integer[] NOT NULL DEFAULT '{}',
    edition       text,
    -- The release as the grab holds it: its offer at its source (the indexer's guid), its
    -- torrent's info hash, the id of its download in the client; its name, the last fallback.
    source        text NOT NULL,
    indexer_id    bigint NOT NULL,
    indexer       text NOT NULL,
    release_key   text NOT NULL,
    info_hash     text CHECK (info_hash ~ '^[0-9A-F]{40}$'),
    download_id   text NOT NULL,
    release       text NOT NULL,
    protocol      text NOT NULL CHECK (protocol IN ('torrent', 'usenet')),
    -- The client, by integration id and by the name it had then, and its own word for the
    -- download's state.
    client        text NOT NULL,
    client_name   text NOT NULL,
    message       text,
    failed_at     timestamptz NOT NULL DEFAULT now(),
    -- The automatic search the failure starts: `due` until the searches' pass takes it, then
    -- `started` (at `searched_at`), `waiting` (three such searches of the scope in the last day:
    -- a press still searches) or `skipped` (the scope is no longer wanted), with why.
    search        text NOT NULL DEFAULT 'due'
                  CHECK (search IN ('due', 'started', 'waiting', 'skipped')),
    search_reason text,
    searched_at   timestamptz,
    -- Allow again: the refusal lifted, by whom and when. The record stays.
    allowed_at    timestamptz,
    allowed_by    text,
    CONSTRAINT failed_releases_allowed CHECK ((allowed_at IS NULL) = (allowed_by IS NULL)),
    CONSTRAINT failed_releases_searched CHECK ((search = 'started') = (searched_at IS NOT NULL))
);
CREATE INDEX failed_releases_scope ON failed_releases (open_key);
CREATE INDEX failed_releases_title ON failed_releases (kind, tmdb_id);
CREATE INDEX failed_releases_due ON failed_releases (id) WHERE search = 'due';

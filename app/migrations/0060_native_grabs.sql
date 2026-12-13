-- A chosen release sent to a download client (GitHub #12): the act of the outbox of kind
-- `client`, action `grab`, and what it was grabbed for.

-- The link a download client fetches a release from, sealed with the installation's key: it can
-- carry an indexer's key. One row per offer of a source, written where the offers of a search or
-- a collection are kept, read by the send of a grab alone. No event, act or answer holds it.
CREATE TABLE release_links (
    -- The offer's source as the search names it: `feed-<uuid>`, or a Prowlarr integration's id.
    source       text NOT NULL,
    -- The indexer at that source: 1 for a feed, Prowlarr's own id for one of its indexers.
    indexer      bigint NOT NULL,
    -- The offer's identifier at its source (`item_key`).
    item_key     text NOT NULL,
    protocol     text NOT NULL CHECK (protocol IN ('torrent', 'usenet')),
    sealed       bytea NOT NULL,
    -- A torrent's info hash, when its magnet or the indexer names it: the magnet's own first.
    info_hash    text CHECK (info_hash ~ '^[0-9A-F]{40}$'),
    -- The release's name and its indexer's, as the search showed them.
    name         text NOT NULL,
    indexer_name text NOT NULL,
    size_bytes   bigint,
    seen_at      timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (source, indexer, item_key)
);
CREATE INDEX release_links_seen ON release_links (seen_at);

-- The offers each Native search returned for its title in a library at a revision, by source,
-- indexer and identifier, with the verdict the search gave each and what it was judged against:
-- a grab of a title names one of these. A verdict holds for a grab only while it is fresh and
-- the policy and the files held are the same; a key grabs only an accepted release, the owner
-- the others by confirming. Kept 30 days, as the links.
CREATE TABLE native_search_offers (
    library_id       text NOT NULL,
    library_revision bigint NOT NULL,
    kind             text NOT NULL CHECK (kind IN ('movie', 'show')),
    tmdb_id          bigint NOT NULL,
    -- The title's scope: a movie's edition (`any` without one), a show's `s<n>e<n>`.
    scope            text NOT NULL,
    source           text NOT NULL,
    indexer          bigint NOT NULL,
    item_key         text NOT NULL,
    verdict          text NOT NULL CHECK (verdict IN ('accepted', 'unconfirmed', 'refused')),
    -- The decision's basis of the verdict: the policy's hash and the fingerprint of the files the
    -- library held (`singularr_core::decision::Basis`).
    policy_hash      text NOT NULL,
    held             text NOT NULL,
    searched_at      timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (library_id, library_revision, kind, tmdb_id, scope, source, indexer, item_key)
);
CREATE INDEX native_search_offers_searched ON native_search_offers (searched_at);

-- What a grab was for, one row per act, written in the transaction that enqueues it. Import
-- (#13) and request fulfillment (#14) read it: the library and its revision, the title, the
-- season and episodes, the edition, the quality profile, the request, the release, the client
-- and `download_id`, the id the client's row in `downloads` carries (`downloads.hash`). Only a
-- read that named the download writes `download_id`: a torrent by the mark it carries, a usenet
-- job by the id SABnzbd returned, or by its name and category among the jobs added since the
-- send. `mark` is the tag every torrent of a grab carries until a read named it.
CREATE TABLE native_grabs (
    act_id           bigint PRIMARY KEY REFERENCES acts (id),
    library_id       text NOT NULL,
    library_revision bigint NOT NULL,
    library_name     text NOT NULL,
    kind             text NOT NULL CHECK (kind IN ('movie', 'show')),
    tmdb_id          bigint NOT NULL,
    -- The catalog's title, when the catalog holds it.
    title_id         bigint,
    title            text NOT NULL,
    year             integer,
    season           integer,
    episodes         integer[] NOT NULL DEFAULT '{}',
    edition          text,
    profile          text NOT NULL,
    -- The open request of the title when the grab was asked (`requests.id`).
    request_id       bigint,
    source           text NOT NULL,
    indexer_id       bigint NOT NULL,
    indexer          text NOT NULL,
    release_key      text NOT NULL,
    release          text NOT NULL,
    size_bytes       bigint,
    protocol         text NOT NULL CHECK (protocol IN ('torrent', 'usenet')),
    info_hash        text CHECK (info_hash ~ '^[0-9A-F]{40}$'),
    client           text NOT NULL,
    category         text,
    mark             text NOT NULL,
    download_id      text,
    -- When the search for this title, library and revision returned the release
    -- (`native_search_offers`): a grab names an offer of that search. And the verdict it gave
    -- it: a release not accepted is grabbed only by the owner, who confirmed it.
    searched_at      timestamptz NOT NULL,
    verdict          text NOT NULL CHECK (verdict IN ('accepted', 'unconfirmed', 'refused')),
    -- When the downloads pass first listed the download.
    listed_at        timestamptz,
    -- When the mark was taken off the torrent, once a read named it.
    unmarked_at      timestamptz,
    created_at       timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX native_grabs_download ON native_grabs (client, download_id)
    WHERE download_id IS NOT NULL;
CREATE INDEX native_grabs_unnamed ON native_grabs (client) WHERE download_id IS NULL;

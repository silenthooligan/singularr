-- A release that brings several episodes of a season (#769): one grab, sent once, for each episode
-- the library lacks or may better.
ALTER TABLE native_search_offers
    -- The episodes a grab of the offer is for, as its search judged them. Empty: the scope's own.
    ADD COLUMN episodes    integer[] NOT NULL DEFAULT '{}',
    -- What the library held of the whole season then, by its fingerprint. NULL: of the scope alone.
    ADD COLUMN season_held text;

-- The episode the search of a grab was for: `episode_tmdb_id` is its identity. NULL in a grab made
-- before, which is for one episode, and for a movie.
ALTER TABLE native_grabs ADD COLUMN asked_episode integer;

-- When the live source was last asked for the episode's whole season, on the episode whose turn it
-- was. NULL: never in that episode's turn.
ALTER TABLE native_search_checks ADD COLUMN season_at timestamptz;

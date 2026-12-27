-- Pin episode overrides to the provider identity seen when the choice was made.
-- Legacy choices remain intact. No provider call or media action is implied.
ALTER TABLE native_monitoring ADD COLUMN episode_tmdb_id bigint
    CHECK (episode_tmdb_id IS NULL OR (episode IS NOT NULL AND episode_tmdb_id > 0));

-- Pin the original download independently of later monitoring changes.
ALTER TABLE native_grabs ADD COLUMN episode_tmdb_id bigint
    CHECK (episode_tmdb_id IS NULL OR episode_tmdb_id > 0);

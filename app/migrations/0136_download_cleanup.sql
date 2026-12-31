-- Download cleanup (#671). How long a grab's torrent went without progress, and when Singularr
-- took the download out of its client, and why.
ALTER TABLE native_grabs
    -- The bytes at the last progress, the seconds its client tried without any since, and the
    -- last read that counted them: a read long after the one before adds two minutes at most.
    ADD COLUMN progress_bytes bigint,
    ADD COLUMN idle_seconds   integer NOT NULL DEFAULT 0,
    ADD COLUMN idle_seen_at   timestamptz,
    ADD COLUMN removed_at     timestamptz,
    ADD COLUMN removed_why    text CHECK (removed_why IN ('failed', 'stuck', 'finished'));

-- A download given up on: the hours it went without progress. None: its client called it failed.
ALTER TABLE failed_releases ADD COLUMN stuck_hours integer;

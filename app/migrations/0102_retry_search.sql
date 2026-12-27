-- A temporary interruption before a replacement search can start (#321).
-- This does not change the daily count, which only counts started searches.
ALTER TABLE failed_releases
    ADD COLUMN interruptions integer NOT NULL DEFAULT 0 CHECK (interruptions BETWEEN 0 AND 3),
    ADD COLUMN retry_at timestamptz;

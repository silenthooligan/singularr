-- A collected release finds a monitored title by any of its names.
SET LOCAL lock_timeout = '5s';

ALTER TABLE native_search_titles ADD COLUMN other_keys text[] NOT NULL DEFAULT '{}';

-- What a trial picked is asked for at once when the schedule is turned on.
ALTER TABLE native_search_checks ADD COLUMN promised boolean NOT NULL DEFAULT false;

-- Names are compared without accents, apostrophes and small words now: every title is read
-- again, and an episode that was left for its show's year alone is looked for again.
UPDATE native_search_titles SET next_at = now();
UPDATE native_search_checks SET collected_due = true, live_at = NULL
WHERE wanted AND reason = 'Release year unconfirmed';

-- The live source is asked for a better file only while the held one is below the cutoff quality.
-- One that only scores below its target waits for a release that comes in.
SET LOCAL lock_timeout = '5s';
ALTER TABLE native_search_checks ADD COLUMN below_quality boolean NOT NULL DEFAULT false;
-- Each title held below its target is read again, so its files say which of the two they are.
UPDATE native_search_titles t SET next_at = now()
 WHERE EXISTS (SELECT FROM native_search_checks c
                WHERE c.library_id = t.library_id AND c.tmdb_id = t.tmdb_id AND c.upgrade);

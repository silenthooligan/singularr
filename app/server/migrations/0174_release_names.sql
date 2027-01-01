-- The release a file was imported from, as the manager's history names it. Sonarr's record of a file
-- leaves it out for most files, and the file's own name says less than the release did.
SET LOCAL lock_timeout = '5s';

ALTER TABLE file_releases ADD COLUMN release_name text CHECK (release_name <> '');

-- What was fetched for a title is looked up at every search for a better file.
CREATE INDEX manager_history_tmdb ON manager_history (kind, tmdb_id);

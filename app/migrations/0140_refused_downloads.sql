-- Downloads refused for what they hold (#686). An import that found a program, no video, an
-- unreadable one, a disc image, an archive or a container its library does not accept is recorded
-- as a failure of its grab: `message` says what was found, and the client's own state of the
-- download, healthy there, does not count.
ALTER TABLE failed_releases ADD COLUMN refused boolean NOT NULL DEFAULT false;

-- Taken out of its client for the same reason.
ALTER TABLE native_grabs DROP CONSTRAINT native_grabs_removed_why_check;
ALTER TABLE native_grabs ADD CONSTRAINT native_grabs_removed_why_check
    CHECK (removed_why IN ('failed', 'stuck', 'finished', 'refused'));

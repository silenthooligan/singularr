-- A library's scheduled search can ask Jackett's indexers live, beside Prowlarr's and those added
-- here.
SET LOCAL lock_timeout = '5s';
ALTER TABLE native_search_schedules DROP CONSTRAINT native_search_schedules_live_source_check;
ALTER TABLE native_search_schedules ADD CONSTRAINT native_search_schedules_live_source_check
    CHECK (live_source IN ('none', 'direct', 'prowlarr', 'jackett'));

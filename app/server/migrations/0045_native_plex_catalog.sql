-- A Native catalog title may be held by a Plex section without a manager or a tracked file.
-- Older server matches supplied metadata only. They acquire ownership on a fresh Native sync.
ALTER TABLE title_server ADD COLUMN native_holding boolean NOT NULL DEFAULT false;
CREATE INDEX title_server_native_library ON title_server (library_id, title_id) WHERE native_holding;

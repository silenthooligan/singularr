-- Rebuilt with each Plex section pass. Missing evidence cannot fulfill a request.
ALTER TABLE title_server ADD COLUMN readable_episode_parts bigint[];

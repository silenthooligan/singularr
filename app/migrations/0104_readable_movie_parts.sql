-- A listing proves an approved movie edition only when Plex says the
-- exact part exists and is accessible in that pass. Older rows wait.
ALTER TABLE title_server ADD COLUMN readable_movie_parts bigint[];

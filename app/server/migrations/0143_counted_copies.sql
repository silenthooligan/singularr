-- The files the totals count. A library Singularr runs beside a connected Radarr or Sonarr has its
-- files read from the media server, and until the manager lets the titles go it lists the same
-- files too. Such a file is one file on the disk: the manager's row counts, the server's does not.
-- Same title, same season and same size in bytes; every reading of a library itself keeps `copies`.
CREATE VIEW counted_copies AS
SELECT c.id, c.title_id, c.library_id, c.engine, c.size_bytes, c.protections, c.mq_score,
       c.date_added
  FROM copies c
 WHERE NOT EXISTS (
        SELECT FROM libraries l
          JOIN copies o ON o.title_id = c.title_id AND o.engine <> c.engine
                       AND o.size_bytes = c.size_bytes
                       AND o.season_number IS NOT DISTINCT FROM c.season_number
          JOIN title_engines te ON te.title_id = o.title_id AND te.engine = o.engine
         WHERE l.id = c.library_id AND l.section_key IS NOT NULL AND l.integration = c.engine);

-- The files the totals and the pages count, each once (0143). While a manager still decides for its
-- titles its row of a file counts and the one of a library beside it does not. Once the manager gave
-- its titles to a library here (`monitoring_transfers`, not brought back) it is the other way round:
-- the library's own row counts, and the manager's row of the same movie or episode does not, whatever
-- size or date the manager still remembers.
CREATE OR REPLACE VIEW counted_copies AS
SELECT c.id, c.title_id, c.library_id, c.engine, c.size_bytes, c.protections, c.mq_score,
       c.date_added
  FROM copies c JOIN titles t ON t.id = c.title_id
 WHERE NOT EXISTS (
        SELECT FROM libraries l
          CROSS JOIN LATERAL (
                SELECT te.engine FROM title_engines te
                 WHERE te.title_id = c.title_id AND te.engine <> c.engine
                   AND (te.engine, t.kind, l.id) NOT IN (
                        SELECT x.manager, x.kind, x.target FROM monitoring_transfers x
                         WHERE x.restored_at IS NULL)
                OFFSET 0) m
          JOIN copies o ON o.title_id = c.title_id AND o.engine = m.engine
                       AND o.size_bytes = c.size_bytes
                       AND COALESCE(o.season_number, -1) = COALESCE(c.season_number, -1)
         WHERE l.id = c.library_id AND l.section_key IS NOT NULL AND l.integration = c.engine)
   AND NOT EXISTS (
        SELECT FROM copies o
         WHERE o.title_id = c.title_id AND o.library_id <> c.library_id
           AND COALESCE(o.season_number, -1) = COALESCE(c.season_number, -1)
           AND (c.season_number IS NULL OR o.episode_numbers && c.episode_numbers)
           AND (c.engine, t.kind, o.library_id) IN (
                SELECT x.manager, x.kind, x.target FROM monitoring_transfers x
                 WHERE x.restored_at IS NULL));

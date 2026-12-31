WITH catalog AS (
    SELECT t.kind, t.tmdb_id, min(t.created_at) AS entered,
           bool_or(EXISTS (SELECT 1 FROM copies c WHERE c.title_id=t.id)
               OR EXISTS (SELECT 1 FROM title_engines e WHERE e.title_id=t.id AND e.file_count>0)
               OR EXISTS (SELECT 1 FROM title_server s WHERE s.title_id=t.id AND s.server_kind='plex')) AS held,
           bool_or(EXISTS (SELECT 1 FROM title_server s WHERE s.title_id=t.id AND s.server_kind='plex'
                     AND ((s.critic_image IN ('rottentomatoes://image.rating.ripe','rottentomatoes://image.rating.rotten','rottentomatoes://image.rating.certified')
                           AND s.critic_rating BETWEEN 0 AND 10)
                          OR s.rating_sources @> '[{"source":"rtCritics"}]'))
               OR EXISTS (SELECT 1 FROM title_engines e WHERE e.title_id=t.id
                     AND e.rating_sources @> '[{"source":"rtCritics"}]')) AS has_critics
    FROM titles t WHERE t.tmdb_id>0 GROUP BY t.kind,t.tmdb_id
), discovery AS (
    SELECT kind,tmdb_id,min(position) AS position FROM discover_items
    WHERE tmdb_id>0 GROUP BY kind,tmdb_id
), due AS (
    SELECT coalesce(c.kind,d.kind) AS kind,coalesce(c.tmdb_id,d.tmdb_id) AS tmdb_id,c.entered,d.position,r.retry_at,
           CASE WHEN c.held THEN c.kind WHEN d.position IS NOT NULL THEN 'discover' ELSE 'catalog' END AS lane,
           CASE WHEN r.retry_at IS NOT NULL THEN 1 WHEN c.has_critics THEN 2 ELSE 0 END AS bucket
    FROM catalog c FULL JOIN discovery d USING (kind,tmdb_id)
    LEFT JOIN request_rating_sets r ON r.kind=coalesce(c.kind,d.kind) AND r.tmdb_id=coalesce(c.tmdb_id,d.tmdb_id) AND r.connector=$1
    WHERE r.retry_at IS NULL OR r.retry_at<=now()
), queues AS (
    SELECT *,row_number() OVER (PARTITION BY lane,bucket ORDER BY retry_at,entered,position,tmdb_id,kind) AS seq
    FROM due
), lanes AS (
    SELECT *,row_number() OVER (PARTITION BY lane ORDER BY seq,bucket) AS turn FROM queues
)
SELECT kind,tmdb_id FROM lanes
ORDER BY turn, CASE lane WHEN 'show' THEN 0 WHEN 'movie' THEN 1 WHEN 'discover' THEN 2 ELSE 3 END
LIMIT $2

-- Use only a complete nonempty file pass from the exact bound server and
-- library. Missing dimensions are not evidence of removal. Persist the
-- episode numbers present at confirmation so a new season or a new episode
-- cannot invalidate a receipt the household already received.
WITH scopes AS MATERIALIZED (
    SELECT i.id,n.library_id,d.revision,i.kind,i.tmdb_id,i.is_4k,
           n.approved_edition, s.season,n.episode
      FROM native_requests n
      JOIN request_intents i ON i.id=n.intent_id
      JOIN defined_libraries d ON d.id=n.library_id
      JOIN defined_plex_sections p ON p.id=d.id
      CROSS JOIN LATERAL unnest(CASE WHEN i.kind='movie' THEN ARRAY[-1] ELSE n.seasons END) s(season)
     WHERE n.state='available' AND n.changed_at <= $3
       AND p.source=$1 AND p.library=ANY($2)
       AND i.seerr_user_id IS NULL AND d.definition#>>'{choices,mode}'='native'
       AND (i.target_library IS NULL OR i.target_library=d.id)
       AND (i.target_library_revision IS NULL OR i.target_library_revision=d.revision)
), observed AS MATERIALIZED (
    SELECT s.id,s.season,s.revision,
           coalesce(array_agg(DISTINCT e.number ORDER BY e.number)
             FILTER (WHERE e.number IS NOT NULL AND p.is_4k>=s.is_4k),'{}') AS parts
      FROM scopes s
      LEFT JOIN request_plex_parts p ON p.library=s.library_id AND p.kind=s.kind
           AND p.tmdb_id=s.tmdb_id AND (s.season=-1 OR p.season_number=s.season)
           AND (s.approved_edition IS NULL OR lower(btrim(p.edition))=lower(btrim(s.approved_edition)))
      LEFT JOIN LATERAL unnest(CASE WHEN p.kind='movie' THEN ARRAY[0] ELSE p.episode_numbers END)
           e(number) ON s.episode IS NULL OR e.number=s.episode
     GROUP BY s.id,s.season,s.revision
    HAVING NOT bool_or(p.kind IS NOT NULL AND (p.is_4k IS NULL OR
            (p.kind='show' AND coalesce(cardinality(p.episode_numbers),0)=0)))
), snapshots AS MATERIALIZED (
    SELECT o.*,h.misses,h.episodes,h.retired,
        CASE WHEN h.episodes IS NULL OR o.parts @> h.episodes THEN 0
             ELSE least(2,h.misses+1) END AS missed
      FROM observed o LEFT JOIN request_availability h ON h.intent_id=o.id AND h.season=o.season
     WHERE (h.intent_id IS NULL AND cardinality(o.parts)>0)
        OR (h.library_revision=o.revision AND h.observed_at<$3)
), saved AS (
    INSERT INTO request_availability(intent_id,season,episodes,library_revision,observed_at,misses,retired)
    SELECT id,season,coalesce(episodes,parts),revision,$3,missed,coalesce(retired,false) OR missed=2
      FROM snapshots
    ON CONFLICT(intent_id,season) DO UPDATE
        SET observed_at=excluded.observed_at, misses=excluded.misses, retired=excluded.retired
        WHERE request_availability.observed_at<excluded.observed_at
    RETURNING intent_id,season,misses
), changed AS (
    SELECT DISTINCT s.intent_id FROM saved s JOIN snapshots o ON o.id=s.intent_id AND o.season=s.season
      WHERE (s.misses=2) IS DISTINCT FROM (coalesce(o.misses,0)=2)
)
SELECT c.intent_id, bool_or(h.misses=2) AS was_missing, bool_or(coalesce(s.misses,h.misses)=2) AS missing
  FROM changed c JOIN request_availability h USING(intent_id)
  LEFT JOIN saved s ON s.intent_id=c.intent_id AND s.season=h.season
 GROUP BY c.intent_id ORDER BY c.intent_id
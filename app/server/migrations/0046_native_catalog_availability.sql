-- The restricted viewer can see a typed catalog holding. Season and episode
-- availability still comes from the independent episode and file evidence.
CREATE OR REPLACE VIEW face_availability WITH (security_barrier) AS
WITH held AS (
    SELECT t.kind, t.tmdb_id FROM titles t
    WHERE t.tmdb_id IS NOT NULL AND EXISTS (SELECT 1 FROM copies c WHERE c.title_id = t.id)
),
native AS (
    SELECT DISTINCT t.kind, t.tmdb_id FROM titles t
    JOIN title_server ts ON ts.title_id = t.id
    WHERE ts.native_holding AND t.tmdb_id IS NOT NULL
),
moving AS (
    SELECT t.kind, t.tmdb_id FROM downloads d JOIN titles t ON t.id = d.title_id
    WHERE t.tmdb_id IS NOT NULL AND d.absent_since IS NULL
      AND CASE WHEN d.protocol = 'usenet'
               THEN coalesce(d.status NOT IN ('completed', 'failed'), true)
               ELSE d.progress < 1 END
    UNION
    SELECT r.kind, r.tmdb_id FROM requests r
    WHERE r.tmdb_id IS NOT NULL AND NOT r.is_4k AND r.status IN ('approved', 'processing')
),
waiting AS (
    SELECT r.kind, r.tmdb_id FROM requests r
    WHERE r.tmdb_id IS NOT NULL AND NOT r.is_4k AND r.status = 'pending'
),
keys AS (SELECT * FROM held UNION SELECT * FROM native UNION SELECT * FROM moving UNION SELECT * FROM waiting)
SELECT k.kind, k.tmdb_id,
       CASE WHEN EXISTS (SELECT 1 FROM held h WHERE h.kind = k.kind AND h.tmdb_id = k.tmdb_id) THEN
                 CASE WHEN k.kind = 'movie' THEN 'available'
                      WHEN EXISTS (SELECT 1 FROM seasons s JOIN titles t ON t.id = s.title_id WHERE t.kind = 'show' AND t.tmdb_id = k.tmdb_id AND s.season_number > 0)
                       AND NOT EXISTS (SELECT 1 FROM seasons s JOIN titles t ON t.id = s.title_id LEFT JOIN face_seasons f ON f.tmdb_id = t.tmdb_id AND f.season_number = s.season_number WHERE t.kind = 'show' AND t.tmdb_id = k.tmdb_id AND s.season_number > 0 AND f.state IS DISTINCT FROM 'available') THEN 'available'
                      ELSE 'partial' END
            WHEN EXISTS (SELECT 1 FROM native n WHERE n.kind = k.kind AND n.tmdb_id = k.tmdb_id) THEN 'inPlex'
            WHEN EXISTS (SELECT 1 FROM moving m WHERE m.kind = k.kind AND m.tmdb_id = k.tmdb_id) THEN 'processing'
            ELSE 'requested' END AS state
FROM keys k;

ALTER TABLE request_intents ADD COLUMN episode_number integer,
    ADD CONSTRAINT request_intents_episode_scope CHECK (
        episode_number IS NULL OR (kind = 'show' AND episode_number > 0
        AND cardinality(seasons) = 1 AND seasons[1] IS NOT NULL AND seasons[1] >= 0));

CREATE UNIQUE INDEX request_intents_active_episode ON request_intents
    (plex_account_id, tmdb_id, seasons, episode_number)
    WHERE episode_number IS NOT NULL AND state IN ('new', 'shadow')
      AND (outcome -> 'gate' ->> 'result') IS DISTINCT FROM 'decline';

-- The portal can read which episode is held without seeing any file or manager details.
CREATE VIEW face_episodes WITH (security_barrier) AS
SELECT DISTINCT t.tmdb_id, c.season_number, e.episode_number
FROM titles t JOIN copies c ON c.title_id = t.id
CROSS JOIN LATERAL unnest(c.episode_numbers) AS e(episode_number)
WHERE t.kind = 'show' AND t.tmdb_id IS NOT NULL AND c.season_number IS NOT NULL
  AND e.episode_number > 0;

CREATE OR REPLACE VIEW face_seasons WITH (security_barrier) AS
WITH totals AS (
    SELECT t.tmdb_id, s.season_number, max(s.total_episode_count) AS total
    FROM titles t JOIN seasons s ON s.title_id = t.id
    WHERE t.kind = 'show' AND t.tmdb_id IS NOT NULL GROUP BY t.tmdb_id, s.season_number
), states AS (
    SELECT e.tmdb_id, e.season_number,
           CASE WHEN max(t.total) > 0 AND count(*) FILTER (WHERE e.episode_number <= t.total) = max(t.total)
                THEN 'available' ELSE 'partial' END AS status
    FROM face_episodes e LEFT JOIN totals t USING (tmdb_id, season_number)
    GROUP BY e.tmdb_id, e.season_number
    UNION ALL
    SELECT r.tmdb_id, n, r.status FROM requests r, unnest(r.seasons) AS n
    WHERE r.kind = 'show' AND r.tmdb_id IS NOT NULL AND NOT r.is_4k
      AND r.status IN ('pending','approved','processing')
)
SELECT tmdb_id, season_number, CASE WHEN bool_or(status = 'available') THEN 'available'
       WHEN bool_or(status IN ('approved','processing')) THEN 'processing'
       WHEN bool_or(status = 'pending') THEN 'requested' ELSE 'partial' END AS state
FROM states GROUP BY tmdb_id, season_number;

CREATE OR REPLACE VIEW face_my_requests WITH (security_barrier) AS
SELECT 'intent'::text AS source, i.id, i.kind, i.tmdb_id, i.seasons, i.title, i.year,
       i.created_at AS asked_at, i.state AS status, i.outcome -> 'gate' ->> 'result' AS gate,
       i.outcome -> 'gate' ->> 'reason' AS gate_reason, NULL::text AS poster_path, false AS is_4k, i.episode_number
FROM request_intents i JOIN face_session s ON s.plex_account_id = i.plex_account_id
UNION ALL
SELECT 'seerr'::text, r.id, r.kind, r.tmdb_id, r.seasons, m.title, m.year, r.requested_at,
       r.status, NULL, NULL, m.poster_path, r.is_4k, NULL::integer
FROM requests r
JOIN face_session s ON r.site = s.site AND r.requested_by_id = s.seerr_user_id
LEFT JOIN request_media m ON m.kind = r.kind AND m.tmdb_id = r.tmdb_id;

CREATE OR REPLACE VIEW face_availability WITH (security_barrier) AS
WITH held AS (
    SELECT t.kind, t.tmdb_id FROM titles t
    WHERE t.tmdb_id IS NOT NULL AND EXISTS (SELECT 1 FROM copies c WHERE c.title_id = t.id)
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
keys AS (SELECT * FROM held UNION SELECT * FROM moving UNION SELECT * FROM waiting)
SELECT k.kind, k.tmdb_id,
       CASE WHEN EXISTS (SELECT 1 FROM held h WHERE h.kind = k.kind AND h.tmdb_id = k.tmdb_id) THEN
                 CASE WHEN k.kind = 'movie' THEN 'available'
                      WHEN EXISTS (SELECT 1 FROM seasons s JOIN titles t ON t.id = s.title_id WHERE t.kind = 'show' AND t.tmdb_id = k.tmdb_id AND s.season_number > 0)
                       AND NOT EXISTS (SELECT 1 FROM seasons s JOIN titles t ON t.id = s.title_id LEFT JOIN face_seasons f ON f.tmdb_id = t.tmdb_id AND f.season_number = s.season_number WHERE t.kind = 'show' AND t.tmdb_id = k.tmdb_id AND s.season_number > 0 AND f.state IS DISTINCT FROM 'available') THEN 'available'
                      ELSE 'partial' END
            WHEN EXISTS (SELECT 1 FROM moving m WHERE m.kind = k.kind AND m.tmdb_id = k.tmdb_id) THEN 'processing'
            ELSE 'requested' END AS state
FROM keys k;

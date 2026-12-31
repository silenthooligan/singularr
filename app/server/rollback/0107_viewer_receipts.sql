-- Stop Singularr first. Keep the recorded decisions and restore the previous view.
BEGIN;
LOCK TABLE _sqlx_migrations, request_intents IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 107 AND success AND description = 'viewer receipts';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0107 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 107 OR (version <> 107 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0107';
    END IF;
END $$;
CREATE OR REPLACE VIEW face_my_requests WITH (security_barrier) AS
SELECT 'intent'::text AS source, i.id, i.kind, i.tmdb_id, COALESCE(m.seasons, i.seasons) AS seasons,
       i.title, i.year, i.created_at AS asked_at,
       COALESCE(m.status, CASE WHEN f.state = 'declined' THEN 'requested'
                               ELSE COALESCE(f.state, i.state) END) AS status,
       CASE WHEN f.version > 0 THEN NULL ELSE i.outcome -> 'gate' ->> 'result' END AS gate,
       CASE WHEN m.status = 'declined' THEN m.reason
            WHEN f.version > 0 THEN NULL
            ELSE i.outcome -> 'gate' ->> 'reason' END AS gate_reason,
       NULL::text AS poster_path, false AS is_4k, i.episode_number,
       i.episode_number IS NOT NULL AND i.episode_tmdb_id IS NULL AND i.episode_tvdb_id IS NULL
           AND (m.id IS NULL OR m.status = 'requested') AS needs_identity,
       m.id IS NOT NULL AS native
FROM request_intents i JOIN face_session s ON s.plex_account_id = i.plex_account_id
LEFT JOIN episode_fulfillment_facts f ON f.id = i.id
LEFT JOIN native_request_states m ON m.id = i.id
UNION ALL
SELECT 'seerr'::text, r.id, r.kind, r.tmdb_id, r.seasons, m.title, m.year, r.requested_at, r.status,
       NULL, NULL, m.poster_path, r.is_4k, NULL::integer, false, false
FROM requests r JOIN face_session s ON r.site = s.site AND r.requested_by_id = s.seerr_user_id
LEFT JOIN request_media m ON m.kind = r.kind AND m.tmdb_id = r.tmdb_id;
DELETE FROM _sqlx_migrations WHERE version = 107;
COMMIT;

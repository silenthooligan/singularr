-- One owner-managed fulfillment for the stable ID allocated by the portal. The outbox,
-- native target identity and selected download remain private to the owner process.
CREATE TABLE episode_fulfillments (
    intent_id bigint PRIMARY KEY REFERENCES request_intents(id),
    approved_at timestamptz NOT NULL DEFAULT now(),
    version bigint NOT NULL DEFAULT 1,
    act_id bigint REFERENCES acts(id),
    download_id text,
    verified_source jsonb,
    CHECK ((act_id IS NULL) = (download_id IS NULL))
);
CREATE VIEW episode_fulfillment_facts AS
SELECT i.id, i.kind, i.seasons[1] AS season, i.episode_number AS episode, i.tmdb_id, i.title,
       i.state AS intent_state, i.outcome -> 'gate' ->> 'result' AS gate,
       f.act_id, f.download_id, a.state AS act_state, coalesce(f.version,0) AS version,
       p.source, f.verified_source,
       CASE WHEN f.intent_id IS NULL THEN 'requested'
            WHEN f.verified_source = p.source THEN 'available'
            WHEN a.state = 'confirmed' THEN 'awaitingPlex'
            WHEN a.state IN ('pending','sending','sent','unknown') THEN 'importing'
            ELSE 'approved' END AS state
FROM request_intents i LEFT JOIN episode_fulfillments f ON f.intent_id=i.id
LEFT JOIN acts a ON a.id=f.act_id
CROSS JOIN (SELECT jsonb_build_array(c.revision, r.revision, r.integration, r.endpoint_hash, r.credential_hash) AS source
            FROM plex_connection c CROSS JOIN plex_runtime r WHERE c.singleton AND r.singleton) p
WHERE i.kind='show' AND i.episode_number IS NOT NULL AND cardinality(i.seasons)=1 AND NOT i.is_4k;
REVOKE ALL ON episode_fulfillments, episode_fulfillment_facts FROM PUBLIC;

CREATE OR REPLACE VIEW face_my_requests WITH (security_barrier) AS
SELECT 'intent'::text AS source, i.id, i.kind, i.tmdb_id, i.seasons, i.title, i.year,
       i.created_at AS asked_at, COALESCE(f.state,i.state) AS status,
       CASE WHEN f.version > 0 THEN NULL ELSE i.outcome -> 'gate' ->> 'result' END AS gate,
       CASE WHEN f.version > 0 THEN NULL ELSE i.outcome -> 'gate' ->> 'reason' END AS gate_reason,
       NULL::text AS poster_path, false AS is_4k, i.episode_number
FROM request_intents i JOIN face_session s ON s.plex_account_id=i.plex_account_id
LEFT JOIN episode_fulfillment_facts f ON f.id=i.id
UNION ALL
SELECT 'seerr'::text,r.id,r.kind,r.tmdb_id,r.seasons,m.title,m.year,r.requested_at,r.status,
       NULL,NULL,m.poster_path,r.is_4k,NULL::integer
FROM requests r JOIN face_session s ON r.site=s.site AND r.requested_by_id=s.seerr_user_id
LEFT JOIN request_media m ON m.kind=r.kind AND m.tmdb_id=r.tmdb_id;

-- Stop the services and back up the database before reverting this migration.
BEGIN;
LOCK TABLE _sqlx_migrations, request_targets, request_intents IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 121 AND success AND description = 'request targets';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0121 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 121 OR (version <> 121 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0121';
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT FROM request_intents WHERE is_4k OR target_revision IS NOT NULL)
        OR EXISTS (SELECT FROM request_targets WHERE library_id IS NOT NULL) THEN
        RAISE EXCEPTION 'Request destinations or receipts still need this version. Restore a verified backup.';
    END IF;
END $$;
CREATE OR REPLACE VIEW public.request_automatic_intents AS
SELECT i.id FROM public.request_intents i
CROSS JOIN public.request_approval_current c
JOIN public.request_approval_versions v ON v.revision=i.approval_revision
JOIN public.request_portal_policy p ON p.revision=i.portal_revision
JOIN public.request_viewer_access a ON a.plex_account_id=i.plex_account_id
LEFT JOIN public.request_viewer_grants g ON g.plex_account_id=i.plex_account_id
WHERE i.seerr_user_id IS NULL AND a.seerr_user_id IS NULL
  AND a.allowed AND a.generation=i.viewer_generation AND i.state='shadow'
  AND i.outcome->>'auto_approve'='true'
  AND ((v.enabled AND c.revision=i.approval_revision AND i.outcome->'policy'->>'verdict'='automatic')
       OR (NOT v.enabled AND g.allowed AND g.auto_approve AND g.generation=i.viewer_generation
           AND NOT EXISTS (SELECT FROM public.request_approval_versions later
                           WHERE later.enabled AND later.revision > v.revision)));
CREATE OR REPLACE VIEW native_request_states AS
SELECT i.id,
       CASE WHEN n.intent_id IS NOT NULL THEN n.state
            WHEN i.state = 'failed' THEN 'failed'
            WHEN i.outcome -> 'gate' ->> 'result' = 'decline' THEN 'declined'
            ELSE 'requested' END AS status,
       CASE WHEN n.intent_id IS NOT NULL THEN n.reason
            WHEN i.state = 'failed' THEN i.outcome ->> 'error'
            WHEN i.outcome -> 'gate' ->> 'result' = 'decline' THEN i.outcome -> 'gate' ->> 'reason'
       END AS reason,
       n.seasons
FROM request_intents i LEFT JOIN native_requests n ON n.intent_id = i.id
WHERE n.intent_id IS NOT NULL
   OR (i.seerr_user_id IS NULL AND NOT i.is_4k
       AND NOT EXISTS (SELECT FROM episode_fulfillments e WHERE e.intent_id = i.id)
       AND EXISTS (SELECT FROM defined_libraries d WHERE NOT d.archived
                   AND d.definition ->> 'kind' = i.kind
                   AND d.definition -> 'choices' ->> 'mode' = 'native'));
-- The portal may read the viewer's status, never the private delivery
-- evidence. Keep the same columns, privileges and security barrier.
CREATE OR REPLACE VIEW public.face_my_requests WITH (security_barrier) AS
WITH viewer AS (
    SELECT s.plex_account_id, s.site, s.seerr_user_id, a.generation,
           (SELECT count(*) FROM public.seerr_users u
             WHERE u.site=s.site AND u.plex_id=s.plex_account_id) = 1 AS unique_account
    FROM public.face_session s JOIN public.request_viewer_access a USING (plex_account_id)
), site_rows AS (
    SELECT r.* FROM public.requests r JOIN viewer v ON r.site=v.site
        AND r.requested_by_id=v.seerr_user_id AND v.unique_account
    -- A send can reach the sync before the worker has checked the
    -- acknowledgment. Suppress that row without confirming the send.
    -- A known number also stays private across a viewer reassignment.
    WHERE NOT EXISTS (
        SELECT FROM public.request_intents old
        LEFT JOIN public.acts a ON a.idempotency_key='connected:' || old.id::text
            AND old.outcome #>> '{_delivery,act}'=a.id::text
            AND a.action='request' AND a.actor='requests:connected'
        WHERE old.site=r.site AND old.seerr_user_id=r.requested_by_id AND (
            (old.outcome #>> '{connected,state}'='confirmed'
             AND old.outcome #>> '{connected,receipt,number}'=r.seerr_id::text
             AND (old.plex_account_id<>v.plex_account_id
                  OR old.viewer_generation IS DISTINCT FROM v.generation))
            OR ((a.state IN ('sending','sent','unknown')
                 OR old.outcome #>> '{connected,state}' IN ('sent','unknown'))
                AND CASE WHEN a.result ->> 'number' IS NOT NULL
                         THEN a.result ->> 'number'=r.seerr_id::text
                              AND (old.plex_account_id<>v.plex_account_id
                                   OR old.viewer_generation IS DISTINCT FROM v.generation
                                   OR (old.kind=r.kind AND old.tmdb_id=r.tmdb_id AND old.is_4k=r.is_4k
                                       AND cardinality(old.seasons)=cardinality(r.seasons)
                                       AND old.seasons @> r.seasons AND r.seasons @> old.seasons))
                         ELSE old.kind=r.kind AND old.tmdb_id=r.tmdb_id AND old.is_4k=r.is_4k
                              AND (
                                  -- The same viewer keeps separate later requests,
                                  -- even if some seasons overlap the interrupted send.
                                  (r.requested_at BETWEEN a.sent_at AND a.sent_at + interval '5 minutes'
                                   AND cardinality(old.seasons)=cardinality(r.seasons)
                                   AND old.seasons @> r.seasons AND r.seasons @> old.seasons)
                                  OR ((old.plex_account_id<>v.plex_account_id
                                       OR old.viewer_generation IS DISTINCT FROM v.generation)
                                      AND (old.kind='movie' OR cardinality(r.seasons)=0
                                           OR old.seasons && r.seasons))
                              )
                              AND to_jsonb(r.seerr_id)>coalesce(
                                  old.outcome #> '{_delivery,before,newest,0}','0'::jsonb)
                    END)
        )
    )
), connected AS (
    SELECT i.id, i.seasons, i.outcome #>> '{connected,state}' AS state,
           i.outcome #> '{connected,receipt}' AS receipt,
           r.id AS synced_id, r.status AS synced_status,
           (r.id IS NULL OR (r.request_status IN ('approved','completed')
                AND i.outcome #>> '{connected,receipt,status}' IN ('2','5'))
                OR r.request_status = CASE i.outcome #>> '{connected,receipt,status}'
                WHEN '1' THEN 'pending' WHEN '2' THEN 'approved' WHEN '3' THEN 'declined'
                WHEN '4' THEN 'failed' WHEN '5' THEN 'completed' END)
             AND EXISTS (SELECT FROM unnest(i.seasons) n
                WHERE (i.outcome #> '{connected,receipt,seasons}' ->> n::text)
                    IS DISTINCT FROM (i.outcome #>> '{connected,receipt,status}')) AS split
    FROM public.request_intents i JOIN viewer v ON i.plex_account_id=v.plex_account_id
        AND i.site=v.site AND i.seerr_user_id=v.seerr_user_id
        AND i.viewer_generation=v.generation AND v.unique_account
    LEFT JOIN site_rows r ON i.outcome #>> '{connected,state}'='confirmed'
        AND i.outcome #>> '{connected,receipt,number}'=r.seerr_id::text
        AND i.kind=r.kind AND i.tmdb_id=r.tmdb_id AND i.is_4k=r.is_4k
        AND cardinality(i.seasons)=cardinality(r.seasons)
        AND i.seasons @> r.seasons AND r.seasons @> i.seasons
    WHERE i.outcome ? 'connected' AND NOT i.is_4k AND i.episode_number IS NULL
)
SELECT 'intent'::text AS source, i.id, i.kind, i.tmdb_id, COALESCE(m.seasons, i.seasons) AS seasons,
       i.title, i.year, i.created_at AS asked_at,
       COALESCE(m.status,
           CASE WHEN c.state='confirmed' AND c.split
                     AND c.synced_status IN ('processing','available','removed')
                    THEN 'connected_' || c.synced_status
                WHEN c.state='confirmed' AND c.split THEN 'connected_split'
                WHEN c.synced_id IS NOT NULL THEN 'connected_' || c.synced_status
                WHEN c.state='confirmed' THEN 'connected_' || CASE c.receipt ->> 'status'
                    WHEN '1' THEN 'pending' WHEN '2' THEN 'approved' WHEN '3' THEN 'declined'
                    WHEN '4' THEN 'failed' WHEN '5' THEN 'completed' ELSE 'checking' END
                WHEN c.state='pending' THEN 'connected_queued'
                WHEN c.state IN ('sent','unknown') THEN 'connected_checking'
                WHEN c.state IN ('failed','cancelled') THEN 'connected_not_sent'
                WHEN f.state='declined' THEN 'requested'
                ELSE COALESCE(f.state, i.state) END) AS status,
       CASE WHEN f.version > 0 THEN NULL ELSE i.outcome -> 'gate' ->> 'result' END AS gate,
       CASE WHEN m.status='declined' THEN m.reason
            WHEN f.version > 0 THEN NULL
            WHEN c.state='confirmed' AND c.split THEN (
                SELECT string_agg('Season ' || n::text || ' ' ||
                    CASE c.receipt -> 'seasons' ->> n::text
                        WHEN '1' THEN 'requested' WHEN '2' THEN 'approved' WHEN '3' THEN 'declined'
                        WHEN '4' THEN 'failed' WHEN '5' THEN 'completed' ELSE 'checking' END,
                    ' / ' ORDER BY n)
                FROM unnest(c.seasons) n)
            WHEN c.id IS NOT NULL THEN NULL
            ELSE i.outcome -> 'gate' ->> 'reason' END AS gate_reason,
       NULL::text AS poster_path, false AS is_4k, i.episode_number,
       i.episode_number IS NOT NULL AND i.episode_tmdb_id IS NULL AND i.episode_tvdb_id IS NULL
           AND (m.id IS NULL OR m.status = 'requested') AS needs_identity,
       m.id IS NOT NULL AS native
FROM public.request_intents i JOIN viewer v ON v.plex_account_id=i.plex_account_id
LEFT JOIN public.episode_fulfillment_facts f ON f.id=i.id
LEFT JOIN public.native_request_states m ON m.id=i.id
LEFT JOIN connected c ON c.id=i.id
UNION ALL
SELECT 'seerr'::text, r.id, r.kind, r.tmdb_id, r.seasons, m.title, m.year, r.requested_at, r.status,
       NULL, NULL, m.poster_path, r.is_4k, NULL::integer, false, false
FROM site_rows r
LEFT JOIN public.request_media m ON m.kind=r.kind AND m.tmdb_id=r.tmdb_id
WHERE NOT EXISTS (SELECT FROM connected c WHERE c.synced_id=r.id);

DROP INDEX request_intents_active_episode;
CREATE UNIQUE INDEX request_intents_active_episode ON request_intents
    (plex_account_id, tmdb_id, seasons, episode_number)
    WHERE episode_number IS NOT NULL AND state IN ('new', 'shadow') AND NOT owner_declined
      AND (outcome -> 'gate' ->> 'result') IS DISTINCT FROM 'decline';
-- Nor is it the receipt a new ask for its episode confirms: the new ask is a request of its own.
CREATE OR REPLACE FUNCTION public.reconfirm_requested_episode() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    previous public.request_intents%ROWTYPE;
BEGIN
    IF NEW.episode_number IS NULL OR NEW.episode_tmdb_id IS NULL THEN
        RETURN NEW;
    END IF;
    -- The preceding session trigger populates the account from the live cookie. Recheck
    -- that account before using the table owner's privileges to fill an existing receipt.
    IF NOT EXISTS (SELECT FROM public.face_session WHERE plex_account_id = NEW.plex_account_id) THEN
        RAISE EXCEPTION 'A current viewer session is required' USING ERRCODE = '28000';
    END IF;
    SELECT * INTO previous FROM public.request_intents
        WHERE plex_account_id=NEW.plex_account_id AND kind='show' AND NOT is_4k
          AND tmdb_id=NEW.tmdb_id AND seasons=NEW.seasons AND episode_number=NEW.episode_number
          AND state IN ('new','shadow') AND NOT owner_declined
          AND (outcome -> 'gate' ->> 'result') IS DISTINCT FROM 'decline'
        FOR UPDATE;
    IF NOT FOUND THEN
        RETURN NEW;
    END IF;
    IF (previous.episode_tmdb_id IS NOT NULL AND previous.episode_tmdb_id <> NEW.episode_tmdb_id)
       OR (previous.episode_tvdb_id IS NOT NULL AND NEW.episode_tvdb_id IS DISTINCT FROM previous.episode_tvdb_id) THEN
        RAISE EXCEPTION 'This request already identifies a different edition of the episode' USING ERRCODE = '22023';
    END IF;
    IF previous.episode_tmdb_id IS NULL OR (previous.episode_tvdb_id IS NULL AND NEW.episode_tvdb_id IS NOT NULL) THEN
        IF EXISTS (SELECT FROM public.episode_fulfillments f WHERE f.intent_id=previous.id
                   AND (f.act_id IS NOT NULL OR f.verified_source IS NOT NULL)) THEN
            RAISE EXCEPTION 'This request has already entered fulfillment' USING ERRCODE = '22023';
        END IF;
        UPDATE public.request_intents SET episode_tmdb_id=NEW.episode_tmdb_id,
            episode_tvdb_id=coalesce(previous.episode_tvdb_id,NEW.episode_tvdb_id)
            WHERE id=previous.id;
    END IF;
    RETURN NULL;
END $$;

DROP VIEW public.face_target_parts;
DROP VIEW public.request_plex_parts;
DROP VIEW public.face_request_targets;
DROP TRIGGER request_intents_pin_target ON public.request_intents;
DROP FUNCTION public.bind_request_target();
ALTER TABLE public.request_intents
    DROP CONSTRAINT request_intents_quality_target,
    DROP COLUMN auto_checked_at, DROP COLUMN target_revision, DROP COLUMN target_library, DROP COLUMN target_library_revision,
    DROP COLUMN target_profile_hash, ADD CONSTRAINT request_intents_is_4k_check CHECK (NOT is_4k);
DROP TABLE public.request_targets;
DELETE FROM _sqlx_migrations WHERE version=121;
COMMIT;

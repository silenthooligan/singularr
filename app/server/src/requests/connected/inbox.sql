-- Only the owner window includes local receipts. An acknowledgment
-- can identify a duplicate, but cannot authorize a status change.
WITH intake AS (
    SELECT i.id,i.site,i.kind,i.tmdb_id,coalesce(i.title,'Unknown title') AS title,i.year,
           i.display_name AS person,i.seerr_user_id AS person_id,i.created_at AS at,i.seasons,
           i.outcome #>> '{connected,state}' AS delivery,
           i.outcome #> '{connected,receipt}' AS receipt,
           coalesce(i.outcome #>> '{connected,receipt,number}',a.result ->> 'number') AS number,
           a.sent_at, a.state AS act_state,
           i.outcome #> '{_delivery,before,newest,0}' AS previous
    FROM request_intents i
    LEFT JOIN acts a ON a.idempotency_key='connected:' || i.id::text
        AND i.outcome #>> '{_delivery,act}'=a.id::text
        AND a.action='request' AND a.actor='requests:connected'
    WHERE $1 AND i.site='plex' AND i.seerr_user_id IS NOT NULL
      AND i.episode_number IS NULL AND NOT i.is_4k AND i.outcome ? 'connected'
), matched AS (
    SELECT i.*,s.id AS synced_id,
           CASE WHEN i.delivery='confirmed' THEN s.status END AS progress,
           CASE WHEN i.delivery='confirmed' THEN s.request_status END AS decision
    FROM intake i
    LEFT JOIN LATERAL (
        SELECT r.id,r.status,r.request_status,count(*) OVER () AS candidates
        FROM requests r
        WHERE r.site=i.site AND r.requested_by_id=i.person_id AND NOT r.is_4k
          AND r.kind=i.kind AND r.tmdb_id=i.tmdb_id
          AND cardinality(r.seasons)=cardinality(i.seasons)
          AND r.seasons @> i.seasons AND i.seasons @> r.seasons
          AND (r.seerr_id::text=i.number OR
               (i.number IS NULL AND i.act_state IN ('sending','unknown')
                AND to_jsonb(r.seerr_id)>coalesce(i.previous,'0'::jsonb)
                AND r.requested_at BETWEEN i.sent_at AND i.sent_at + interval '5 minutes'))
    ) s ON s.candidates=1
), connected AS MATERIALIZED (
    SELECT i.id,i.kind,i.tmdb_id,i.title,i.year,i.person,i.person_id,i.at,i.seasons,i.synced_id,
        CASE WHEN i.delivery IN ('failed','cancelled') THEN 'failed'
             WHEN i.delivery<>'confirmed' THEN 'pending'
             WHEN i.progress='removed' THEN 'missing'
             WHEN i.progress IN ('available','processing') THEN i.progress
             WHEN split.detail IS NOT NULL THEN 'attention'
             WHEN i.decision IN ('pending','approved','declined','failed') THEN i.decision
             WHEN i.synced_id IS NOT NULL THEN 'attention'
             ELSE CASE i.receipt ->> 'status' WHEN '1' THEN 'pending' WHEN '2' THEN 'approved'
                 WHEN '3' THEN 'declined' WHEN '4' THEN 'failed' ELSE 'attention' END END AS status,
        CASE WHEN i.delivery='pending' THEN 'Waiting to send'
             WHEN i.delivery IN ('failed','cancelled') THEN 'Request did not go through'
             WHEN i.delivery<>'confirmed' THEN 'Waiting for confirmation'
             WHEN i.progress='removed' THEN 'Removed'
             WHEN i.progress='processing' THEN 'Downloading'
             WHEN i.progress='available' THEN 'Available'
             WHEN split.detail IS NOT NULL THEN 'Decisions by season'
             WHEN i.decision='pending' THEN 'Awaiting approval'
             WHEN i.decision='approved' THEN 'Approved'
             WHEN i.decision='declined' THEN 'Declined'
             WHEN i.decision='failed' THEN 'Failed'
             WHEN i.synced_id IS NOT NULL THEN 'Awaiting an update'
             ELSE CASE i.receipt ->> 'status'
                 WHEN '1' THEN 'Awaiting approval' WHEN '2' THEN 'Approved' WHEN '3' THEN 'Declined'
                 WHEN '4' THEN 'Failed' WHEN '5' THEN 'Completed' ELSE 'Awaiting an update' END
             END AS label,
        split.detail
    FROM matched i
    LEFT JOIN LATERAL (
        SELECT string_agg('Season ' || n::text || ' ' ||
             CASE i.receipt -> 'seasons' ->> n::text
                 WHEN '1' THEN 'requested' WHEN '2' THEN 'approved' WHEN '3' THEN 'declined'
                 WHEN '4' THEN 'failed' WHEN '5' THEN 'completed' ELSE 'checking' END,
             ' / ' ORDER BY n) AS detail
        FROM unnest(i.seasons) n
        WHERE i.delivery='confirmed'
          AND (i.synced_id IS NULL OR (i.decision IN ('approved','completed') AND i.receipt ->> 'status' IN ('2','5'))
               OR i.decision=CASE i.receipt ->> 'status' WHEN '1' THEN 'pending'
                   WHEN '2' THEN 'approved' WHEN '3' THEN 'declined'
                   WHEN '4' THEN 'failed' WHEN '5' THEN 'completed' END)
        HAVING bool_or((i.receipt -> 'seasons' ->> n::text) IS DISTINCT FROM (i.receipt ->> 'status'))
    ) split ON true
), moved AS (
    -- A request of Seerr that went on as Singularr's own is that one from then on. Given back, it
    -- is Seerr's again.
    SELECT h.request_id FROM seerr_transfer_history h
    JOIN seerr_transfers x ON x.id=h.transfer_id
    JOIN native_requests n ON n.intent_id=h.intent_id
    WHERE x.reverted_revision IS NULL OR n.state<>'declined'
)

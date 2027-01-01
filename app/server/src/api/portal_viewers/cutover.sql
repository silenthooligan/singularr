-- Continue the connected inbox query with the private cutover totals.
SELECT
 (SELECT count(DISTINCT u.plex_id) FROM seerr_users u WHERE u.site='plex' AND u.plex_id>0
     AND NOT EXISTS (SELECT FROM request_viewer_grants g WHERE g.plex_account_id=u.plex_id AND NOT g.allowed)) AS linked,
 (SELECT count(*) FROM request_viewer_grants WHERE allowed) AS individual,
 (SELECT count(*) FROM request_viewer_grants WHERE allowed AND auto_approve) AS automatic,
 (SELECT count(*) FROM request_viewer_grants WHERE NOT allowed) AS blocked,
 (SELECT count(*) FROM request_sessions s WHERE s.expires_at>now() AND NOT EXISTS
     (SELECT FROM request_session_ends e WHERE e.token_sha256=s.token_sha256)) AS sessions,
 (SELECT count(*) FROM requests r WHERE r.site='plex'
     AND (r.request_status='pending' OR (r.request_status='approved' AND r.media_status<>'available')
      OR (r.request_status='completed' AND r.media_status IN ('pending','processing','partially_available')))
     AND NOT EXISTS (SELECT FROM connected c JOIN request_intents i ON i.id=c.id
          WHERE c.synced_id=r.id AND i.outcome#>>'{connected,state}' IN ('pending','sending','sent','unknown'))) AS mirrored_open,
 -- Reuse the inbox's exact account, title, season and request number matching.
 -- An acknowledged submission can precede its first appearance in a sync.
 (SELECT count(DISTINCT i.outcome#>>'{connected,receipt,number}')
    FROM connected c JOIN request_intents i ON i.id=c.id
    WHERE c.synced_id IS NULL AND i.outcome#>>'{connected,state}'='confirmed'
      AND (i.outcome#>>'{connected,receipt,status}' IN ('1','2')
         OR EXISTS (SELECT FROM unnest(i.seasons) n
              WHERE i.outcome#>'{connected,receipt,seasons}'->>n::text IN ('1','2')))) AS awaiting_sync,
 (SELECT count(*) FROM request_intents WHERE seerr_user_id IS NOT NULL AND episode_number IS NULL AND
     (state='new' OR outcome#>>'{connected,state}' IN ('pending','sending','sent','unknown'))) AS unconfirmed,
 -- A single episode can be fulfilled locally for a linked viewer. Prefer
 -- Singularr's own decision when both options were initially available.
 (SELECT count(*) FROM request_intents i LEFT JOIN native_request_states n ON n.id=i.id
     LEFT JOIN episode_fulfillment_facts e ON e.id=i.id
     WHERE (i.seerr_user_id IS NULL OR i.episode_number IS NOT NULL)
       AND (i.state='new' OR coalesce(n.status,e.state) IN ('requested','approved','downloading','importing','awaitingPlex'))
       AND NOT EXISTS (SELECT FROM request_withdrawals w WHERE w.intent_id=i.id)) AS local_open,
 (SELECT id FROM seerr_transfers WHERE reverted_revision IS NULL) AS transfer,
 EXISTS(SELECT FROM seerr_transfers WHERE reverted_revision IS NULL AND last_revision=$2) AS can_restore_rules,
 (SELECT count(*) FROM seerr_transfer_reservations WHERE reverted_revision IS NULL AND released_revision IS NULL) AS reservations,
 (SELECT count(*) FROM seerr_transfer_reservations WHERE reverted_revision IS NULL AND released_revision IS NULL
     AND status<>'available') AS imported_open,
 ((SELECT count(*) FROM request_current_recipients WHERE verified_at IS NOT NULL)
     + (SELECT count(*) FROM request_current_addresses WHERE decisions OR ready)) AS verified_mail,
 ((SELECT count(*) FROM request_updates WHERE mail_state IN ('pending','uncertain','refused'))
     + (SELECT count(*) FROM request_letters WHERE state IN ('pending','uncertain','refused'))) AS mail_attention,
 (SELECT count(*) FROM request_issues WHERE resolved_at IS NULL) AS open_issues,
 (SELECT count(*) FROM request_watchlists w JOIN request_viewer_access a USING(plex_account_id)
     WHERE w.portal_revision=$3 AND a.generation=w.generation AND a.allowed AND a.seerr_user_id IS NULL
     AND (w.follow_movies OR w.follow_shows)) AS watchlists

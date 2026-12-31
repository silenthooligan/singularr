-- Down script of 0079 (Native requests): the schema as the migrations before it left it. Stop
-- Singularr first, then run this file as the migration owner, the owner of the database's tables
-- (`-U singularr` on a standard installation):
--
--   psql -v ON_ERROR_STOP=1 -U singularr -f server/rollback/0079_native_requests.sql
--
-- It holds its own BEGIN and COMMIT: however it is run, it changes nothing unless every
-- statement succeeds. It refuses, and changes nothing, unless 79 is the last migration applied
-- (by number and by the time it was applied). The owner's decisions on portal requests and their
-- states go with their table, and each viewer's automatic approval with its column; the
-- requests then read as recorded, waiting for the owner. The monitoring choices the approvals
-- made, the grabs and the imports stay.
BEGIN;
LOCK TABLE _sqlx_migrations, request_intents IN ACCESS EXCLUSIVE MODE;

DO $$
DECLARE
    v_installed timestamptz;
BEGIN
    SELECT installed_on INTO v_installed FROM _sqlx_migrations
    WHERE version = 79 AND success AND description = 'native requests';
    IF v_installed IS NULL THEN
        RAISE EXCEPTION 'the down script of 0079 refuses: migration 79 (native requests) is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 79 OR (version <> 79 AND installed_on >= v_installed)) THEN
        RAISE EXCEPTION 'the down script of 0079 refuses: a migration was applied after 79';
    END IF;
END $$;

-- My requests as 0042 left it.
DROP VIEW face_my_requests;
CREATE VIEW face_my_requests WITH (security_barrier) AS
SELECT 'intent'::text AS source, i.id, i.kind, i.tmdb_id, i.seasons, i.title, i.year,
       i.created_at AS asked_at, CASE WHEN f.state='declined' THEN 'requested' ELSE COALESCE(f.state,i.state) END AS status,
       CASE WHEN f.version > 0 THEN NULL ELSE i.outcome -> 'gate' ->> 'result' END AS gate,
       CASE WHEN f.version > 0 THEN NULL ELSE i.outcome -> 'gate' ->> 'reason' END AS gate_reason,
       NULL::text AS poster_path, false AS is_4k, i.episode_number,
       i.episode_number IS NOT NULL AND i.episode_tmdb_id IS NULL AND i.episode_tvdb_id IS NULL AS needs_identity
FROM request_intents i JOIN face_session s ON s.plex_account_id=i.plex_account_id
LEFT JOIN episode_fulfillment_facts f ON f.id=i.id
UNION ALL
SELECT 'seerr'::text,r.id,r.kind,r.tmdb_id,r.seasons,m.title,m.year,r.requested_at,r.status,
       NULL,NULL,m.poster_path,r.is_4k,NULL::integer,false
FROM requests r JOIN face_session s ON r.site=s.site AND r.requested_by_id=s.seerr_user_id
LEFT JOIN request_media m ON m.kind=r.kind AND m.tmdb_id=r.tmdb_id;
DO $$
BEGIN
    IF EXISTS (SELECT FROM pg_roles WHERE rolname = 'singularr_requests') THEN
        GRANT SELECT ON face_my_requests TO singularr_requests;
    END IF;
END $$;

-- The episode receipt a new ask confirms, as 0043 left it.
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
          AND state IN ('new','shadow') AND (outcome -> 'gate' ->> 'result') IS DISTINCT FROM 'decline'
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

-- The active episode requests as 0037 left them: an owner's decline is no longer read. It goes
-- into the receipt's gate result first, so 0037's index and 0043's trigger still leave the
-- declined receipt out, and a later ask of the same episode stands beside it.
UPDATE request_intents
   SET outcome = coalesce(outcome, '{}'::jsonb) || jsonb_build_object('gate',
           coalesce(outcome -> 'gate', '{}'::jsonb) || '{"result": "decline"}'::jsonb)
 WHERE owner_declined;
DROP INDEX request_intents_active_episode;
ALTER TABLE request_intents DROP COLUMN owner_declined;
CREATE UNIQUE INDEX request_intents_active_episode ON request_intents
    (plex_account_id, tmdb_id, seasons, episode_number)
    WHERE episode_number IS NOT NULL AND state IN ('new', 'shadow')
      AND (outcome -> 'gate' ->> 'result') IS DISTINCT FROM 'decline';

DROP VIEW native_request_states;
DROP TRIGGER native_requests_notify ON native_requests;
DROP FUNCTION native_requests_notify();
DROP TABLE native_requests;
DROP INDEX native_imports_intent;
ALTER TABLE native_grabs DROP COLUMN intent_id;
ALTER TABLE request_viewer_grants DROP COLUMN auto_approve;

DELETE FROM _sqlx_migrations WHERE version = 79;
COMMIT;

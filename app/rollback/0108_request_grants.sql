-- Stop Singularr before restoring the previous intake trigger.
BEGIN;
LOCK TABLE _sqlx_migrations, request_intents IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 108 AND success AND description = 'request grants';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0108 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 108 OR (version <> 108 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0108';
    END IF;
    IF EXISTS (SELECT FROM request_intents i JOIN acts a
                    ON a.idempotency_key='connected:' || i.id::text
                WHERE i.request_grants IS NOT NULL AND a.state NOT IN ('confirmed','failed','cancelled')) THEN
        RAISE EXCEPTION 'Settle outstanding connected requests before removing grant history';
    END IF;
END $$;
CREATE OR REPLACE FUNCTION public.request_intents_from_session() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    s record;
BEGIN
    PERFORM public.lock_request_viewer(plex_account_id) FROM public.request_sessions
        WHERE token_sha256 = public.face_token_sha256();
    SELECT * INTO s FROM public.face_session;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'A current viewer session is required' USING ERRCODE = '28000';
    END IF;
    IF (SELECT count(*) FROM public.request_intents WHERE plex_account_id = s.plex_account_id
          AND created_at > now() - interval '1 hour') >= 30 THEN
        RAISE EXCEPTION 'Too many requests in the last hour' USING ERRCODE = '53400';
    END IF;
    NEW.plex_account_id := s.plex_account_id;
    SELECT generation INTO STRICT NEW.viewer_generation FROM public.request_viewer_access
        WHERE plex_account_id = s.plex_account_id AND allowed;
    NEW.display_name := s.display_name;
    NEW.site := s.site;
    NEW.seerr_user_id := s.seerr_user_id;
    NEW.is_4k := false;
    NEW.state := 'new';
    -- The transaction and sequence may predate another intake waiting on this viewer.
    -- Allocate receipt order after obtaining the lock so a later commit cannot jump ahead
    -- of an already evaluated season reservation, even across a clock adjustment.
    SELECT greatest(clock_timestamp(), max(created_at) + interval '1 microsecond') INTO NEW.created_at
        FROM public.request_intents WHERE plex_account_id = s.plex_account_id;
    NEW.processed_at := NULL;
    NEW.outcome := NULL;
    RETURN NEW;
END $$;
ALTER TABLE public.request_intents DROP COLUMN request_grants;
DROP TABLE public.request_worker;
DELETE FROM _sqlx_migrations WHERE version = 108;
COMMIT;

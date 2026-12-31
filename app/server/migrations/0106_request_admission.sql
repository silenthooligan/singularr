-- Only a new receipt can prove which admission the viewer used.
-- Existing receipts stay readable, with no permission to deliver them.
ALTER TABLE public.request_intents ADD COLUMN viewer_generation bigint;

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

CREATE OR REPLACE FUNCTION public.end_removed_viewer_sessions() RETURNS trigger
    LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF OLD.site <> 'plex' OR OLD.plex_id IS NULL THEN RETURN NULL; END IF;
    IF TG_OP = 'UPDATE' AND OLD.plex_id IS NOT DISTINCT FROM NEW.plex_id
       AND OLD.site = NEW.site AND OLD.seerr_user_id = NEW.seerr_user_id THEN RETURN NULL; END IF;
    PERFORM public.lock_request_viewer(OLD.plex_id);
    -- An inherited viewer has no grant row to advance. Retire the
    -- admission permanently even if an identical mapping returns.
    UPDATE public.request_intents SET viewer_generation=NULL
     WHERE plex_account_id=OLD.plex_id AND site=OLD.site
       AND seerr_user_id=OLD.seerr_user_id AND viewer_generation IS NOT NULL;
    IF NOT EXISTS (SELECT FROM public.request_viewer_grants WHERE plex_account_id = OLD.plex_id AND allowed) THEN
        INSERT INTO public.request_session_ends(token_sha256)
        SELECT token_sha256 FROM public.request_sessions
        WHERE plex_account_id = OLD.plex_id AND seerr_user_id = OLD.seerr_user_id AND expires_at > now()
        ON CONFLICT DO NOTHING;
    END IF;
    RETURN NULL;
END $$;

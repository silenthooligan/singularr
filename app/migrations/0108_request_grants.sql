-- Older requests have no evidence of a grant at the time of submission.
ALTER TABLE public.request_intents ADD COLUMN request_grants jsonb;

-- The active owner's configuration can override a saved grant. Bind each
-- submission to one group of matching owner replicas through dispatch.
CREATE TABLE public.request_worker (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    run_id text NOT NULL,
    policy jsonb NOT NULL
);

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
    -- A transaction can start before this request but grant permission later.
    -- Record only saved request grants visible when the portal inserts the row.
    SELECT jsonb_build_object('run', w.run_id, 'saved', (
        SELECT coalesce(jsonb_object_agg(a.integration, extract(epoch FROM a.saved_at)), '{}'::jsonb)
          FROM public.integration_access a WHERE a.action='request' AND a.access='act'))
      INTO NEW.request_grants
      FROM public.request_worker w WHERE NEW.seerr_user_id IS NOT NULL;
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

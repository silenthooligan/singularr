-- Viewer admission belongs to the owner process. A verified Plex account is the stable
-- receipt owner; its optional Seerr mapping only identifies connected requests.
CREATE TABLE public.request_viewer_grants (
    plex_account_id bigint PRIMARY KEY CHECK (plex_account_id > 0),
    display_name text NOT NULL CHECK (length(btrim(display_name)) BETWEEN 1 AND 120
                                      AND display_name !~ '[[:cntrl:]@]'),
    allowed boolean NOT NULL,
    generation bigint NOT NULL CHECK (generation >= 0)
);
ALTER TABLE public.request_intents ALTER COLUMN seerr_user_id DROP NOT NULL;
ALTER TABLE public.request_sessions ALTER COLUMN seerr_user_id DROP NOT NULL,
    ADD COLUMN viewer_generation bigint NOT NULL DEFAULT 0;
CREATE INDEX request_sessions_account ON public.request_sessions (plex_account_id);
CREATE INDEX request_intents_viewer_show_order ON public.request_intents (plex_account_id, tmdb_id, created_at, id)
    WHERE kind = 'show' AND NOT is_4k;

-- Keep one deterministic mapping even if a connected installation mirrors duplicates.
CREATE VIEW public.request_viewer_access AS
SELECT COALESCE(g.plex_account_id, u.plex_id) AS plex_account_id,
       COALESCE(g.display_name, u.display_name) AS display_name,
       COALESCE(g.allowed, true) AS allowed,
       CASE WHEN g.plex_account_id IS NULL THEN 'seerr' ELSE 'native' END AS source,
       COALESCE(g.generation, 0) AS generation, u.seerr_user_id, COALESCE(u.is_owner, false) AS is_owner
FROM public.request_viewer_grants g FULL JOIN (
    SELECT DISTINCT ON (plex_id) plex_id, display_name, seerr_user_id, is_owner
    FROM public.seerr_users WHERE site = 'plex' AND plex_id > 0
    ORDER BY plex_id, seerr_user_id
) u ON u.plex_id = g.plex_account_id;
REVOKE ALL ON public.request_viewer_grants, public.request_viewer_access FROM PUBLIC;

CREATE OR REPLACE VIEW public.face_account WITH (security_barrier) AS
SELECT plex_account_id, display_name, seerr_user_id, is_owner
FROM public.request_viewer_access WHERE allowed
  AND plex_account_id = NULLIF(current_setting('marquee.plex_account', true), '')::bigint;

-- Existing connected cookies have generation zero. Re-admission never restores a cookie
-- from a previous grant. A changed connector mapping requires another Plex sign-in before
-- that mapping's receipts or owner link are available.
CREATE OR REPLACE VIEW public.face_session WITH (security_barrier) AS
SELECT s.plex_account_id, a.display_name, s.site,
       CASE WHEN a.seerr_user_id = s.seerr_user_id THEN a.seerr_user_id END AS seerr_user_id,
       s.expires_at, (a.is_owner AND a.seerr_user_id IS NOT DISTINCT FROM s.seerr_user_id) AS is_owner
FROM public.request_sessions s
JOIN public.request_viewer_access a ON a.plex_account_id = s.plex_account_id
WHERE s.token_sha256 = public.face_token_sha256() AND s.expires_at > clock_timestamp()
  AND a.allowed AND a.generation = s.viewer_generation
  AND NOT EXISTS (SELECT FROM public.request_session_ends e WHERE e.token_sha256 = s.token_sha256);

-- Sign-in, revocation and intake serialize for this identity, including its first grant
-- when there is no row to lock. The key space is separate from the platform's leases.
CREATE FUNCTION public.lock_request_viewer(id bigint) RETURNS void
    LANGUAGE sql VOLATILE SET search_path = pg_catalog, pg_temp AS $$
    SELECT pg_advisory_xact_lock(hashtextextended('singularr:request-viewer:' || id::text, 0))
$$;
REVOKE ALL ON FUNCTION public.lock_request_viewer(bigint) FROM PUBLIC;

CREATE OR REPLACE FUNCTION public.request_sessions_from_account() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    a record;
BEGIN
    PERFORM public.lock_request_viewer(NEW.plex_account_id);
    SELECT * INTO a FROM public.request_viewer_access WHERE plex_account_id = NEW.plex_account_id AND allowed;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'This Plex account has no viewer access' USING ERRCODE = '28000';
    END IF;
    NEW.viewer_generation := a.generation;
    NEW.seerr_user_id := a.seerr_user_id;
    NEW.display_name := a.display_name;
    NEW.site := 'plex';
    NEW.created_at := now();
    NEW.expires_at := least(NEW.expires_at, now() + interval '30 days');
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION public.request_sessions_from_account() FROM PUBLIC;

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
REVOKE ALL ON FUNCTION public.request_intents_from_session() FROM PUBLIC;

-- Retire orphaned connected cookies on upgrade and whenever a synced identity goes away.
-- A separate native grant keeps that person's portal available without the connector.
INSERT INTO public.request_session_ends(token_sha256)
SELECT s.token_sha256 FROM public.request_sessions s
WHERE s.expires_at > now() AND NOT EXISTS (SELECT FROM public.request_viewer_access a
      WHERE a.plex_account_id = s.plex_account_id AND a.seerr_user_id = s.seerr_user_id)
ON CONFLICT DO NOTHING;

CREATE FUNCTION public.end_removed_viewer_sessions() RETURNS trigger
    LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF OLD.site <> 'plex' OR OLD.plex_id IS NULL THEN RETURN NULL; END IF;
    IF TG_OP = 'UPDATE' AND OLD.plex_id IS NOT DISTINCT FROM NEW.plex_id
       AND OLD.site = NEW.site AND OLD.seerr_user_id = NEW.seerr_user_id THEN RETURN NULL; END IF;
    PERFORM public.lock_request_viewer(OLD.plex_id);
    IF NOT EXISTS (SELECT FROM public.request_viewer_grants WHERE plex_account_id = OLD.plex_id AND allowed) THEN
        INSERT INTO public.request_session_ends(token_sha256)
        SELECT token_sha256 FROM public.request_sessions
        WHERE plex_account_id = OLD.plex_id AND seerr_user_id = OLD.seerr_user_id AND expires_at > now()
        ON CONFLICT DO NOTHING;
    END IF;
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION public.end_removed_viewer_sessions() FROM PUBLIC;
CREATE TRIGGER end_removed_viewer_sessions AFTER DELETE OR UPDATE OF plex_id, site, seerr_user_id ON public.seerr_users
    FOR EACH ROW EXECUTE FUNCTION public.end_removed_viewer_sessions();

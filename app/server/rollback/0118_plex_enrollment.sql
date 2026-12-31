-- Stop the services and back up the database before reverting this migration.
BEGIN;
LOCK TABLE _sqlx_migrations, request_portal_policy, request_sessions, request_session_ends IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 118 AND success AND description = 'plex enrollment';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0118 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 118 OR (version <> 118 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0118';
    END IF;
END $$;
-- End sessions before restoring a policy that may allow inherited access again.
INSERT INTO public.request_session_ends (token_sha256)
SELECT token_sha256 FROM public.request_sessions WHERE expires_at > now()
ON CONFLICT DO NOTHING;
CREATE OR REPLACE VIEW public.request_viewer_access AS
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

CREATE OR REPLACE VIEW public.face_account WITH (security_barrier) AS
SELECT plex_account_id, display_name, seerr_user_id, is_owner
FROM public.request_viewer_access WHERE allowed
  AND plex_account_id = NULLIF(current_setting('marquee.plex_account', true), '')::bigint;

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
DROP INDEX public.request_shared_sessions;
DROP VIEW public.face_plex_enrollment;
DROP VIEW public.request_plex_server;
DROP TABLE public.request_portal_policy;
DELETE FROM _sqlx_migrations WHERE version = 118;
COMMIT;

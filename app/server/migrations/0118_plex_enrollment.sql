-- An owner can choose to run Requests independently. The portal can see only the
-- active revision. It cannot change the policy or read the selected server identity.
CREATE TABLE public.request_portal_policy (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    singularr_only boolean NOT NULL DEFAULT false,
    plex_server text,
    plex_machine text,
    plex_revision bigint,
    CHECK ((plex_machine IS NULL AND plex_server IS NULL AND plex_revision IS NULL)
        OR (singularr_only AND plex_machine IS NOT NULL AND length(plex_machine) BETWEEN 1 AND 128
            AND plex_server IS NOT NULL AND plex_revision IS NOT NULL))
);
INSERT INTO public.request_portal_policy DEFAULT VALUES;
REVOKE ALL ON TABLE request_portal_policy FROM PUBLIC;

-- A short or incomplete catalog must not make a second server look like the first.
CREATE VIEW public.request_plex_server AS
SELECT l.integration, min(l.machine_id) AS machine
FROM public.libraries l
LEFT JOIN public.markers m ON m.scope=l.integration AND m.name='plays.machine'
WHERE l.section_key IS NOT NULL AND l.kind IN ('movie','show')
GROUP BY l.integration
HAVING count(DISTINCT l.machine_id)=1
   AND bool_and(l.machine_id IS NOT NULL AND l.machine_id ~ '^[a-zA-Z0-9-]{1,128}$'
       AND (m.scope IS NULL OR m.value->>'id' IS NOT DISTINCT FROM l.machine_id));
REVOKE ALL ON TABLE request_plex_server FROM PUBLIC;

CREATE VIEW public.face_plex_enrollment WITH (security_barrier) AS
SELECT p.revision FROM public.request_portal_policy p
JOIN public.plex_connection c ON c.singleton AND c.revision=p.plex_revision
WHERE p.singularr_only AND p.plex_machine IS NOT NULL AND EXISTS (
    SELECT FROM public.request_plex_server l WHERE l.integration=p.plex_server AND l.machine=p.plex_machine
);
REVOKE ALL ON TABLE face_plex_enrollment FROM PUBLIC;

-- Negative generations identify short-lived Plex admissions. They can never
-- match the nonnegative generation of an explicit grant or inherited account.
CREATE INDEX request_shared_sessions ON public.request_sessions(viewer_generation, plex_account_id, expires_at)
    WHERE viewer_generation < 0;
CREATE OR REPLACE VIEW public.request_viewer_access AS
SELECT COALESCE(g.plex_account_id, u.plex_id) AS plex_account_id,
       COALESCE(g.display_name, u.display_name) AS display_name,
       COALESCE(g.allowed, true) AS allowed,
       CASE WHEN g.plex_account_id IS NULL THEN 'seerr' ELSE 'native' END AS source,
       COALESCE(g.generation, 0) AS generation, u.seerr_user_id, COALESCE(u.is_owner, false) AS is_owner
FROM public.request_viewer_grants g FULL JOIN (
    SELECT DISTINCT ON (plex_id) plex_id, display_name, seerr_user_id, is_owner
    FROM public.seerr_users WHERE site = 'plex' AND plex_id > 0
      AND EXISTS (SELECT FROM public.request_portal_policy WHERE NOT singularr_only)
    ORDER BY plex_id, seerr_user_id
) u ON u.plex_id = g.plex_account_id
UNION ALL
(SELECT DISTINCT ON (s.plex_account_id) s.plex_account_id, s.display_name, true, 'plex',
       s.viewer_generation, NULL::bigint, false
FROM public.request_sessions s JOIN public.face_plex_enrollment p ON s.viewer_generation = -p.revision
WHERE s.viewer_generation < 0 AND s.expires_at > clock_timestamp()
  AND NOT EXISTS (SELECT FROM public.request_session_ends e WHERE e.token_sha256=s.token_sha256)
  AND NOT EXISTS (SELECT FROM public.request_viewer_grants g WHERE g.plex_account_id=s.plex_account_id)
ORDER BY s.plex_account_id, s.id DESC);

-- An earlier shared session is never authorization to start a new one.
CREATE OR REPLACE VIEW public.face_account WITH (security_barrier) AS
SELECT plex_account_id, display_name, seerr_user_id, is_owner
FROM public.request_viewer_access WHERE allowed AND source <> 'plex'
  AND plex_account_id = NULLIF(current_setting('marquee.plex_account', true), '')::bigint;

CREATE OR REPLACE FUNCTION public.request_sessions_from_account() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    a record;
    p record;
    proof jsonb;
BEGIN
    SELECT * INTO STRICT p FROM public.request_portal_policy FOR SHARE;
    PERFORM public.lock_request_viewer(NEW.plex_account_id);
    SELECT * INTO a FROM public.request_viewer_access WHERE plex_account_id = NEW.plex_account_id;
    proof := nullif(current_setting('singularr.plex_admission', true), '')::jsonb;
    NEW.site := 'plex';
    NEW.created_at := now();
    IF proof IS NOT NULL THEN
        -- Only the verified server IDs from this PIN exchange, never a token,
        -- address, owner flag, sign-in from another account or lasting grant.
        IF a.allowed IS FALSE OR (a.source IS NOT NULL AND a.source <> 'plex')
           OR NEW.sign_in_sha256 IS NULL OR NEW.plex_account_id <= 0
           OR proof->>'account' IS DISTINCT FROM NEW.plex_account_id::text
           OR proof->>'revision' IS DISTINCT FROM p.revision::text
           OR proof->>'pin' IS DISTINCT FROM NEW.sign_in_sha256
           OR NOT EXISTS (SELECT FROM public.face_plex_enrollment WHERE revision=p.revision)
           OR jsonb_typeof(proof->'servers') IS DISTINCT FROM 'array'
           OR ((proof->'servers') ? p.plex_machine) IS NOT TRUE THEN
            RAISE EXCEPTION 'No active Plex admission' USING ERRCODE = '28000';
        END IF;
        NEW.viewer_generation := -p.revision;
        NEW.display_name := CASE WHEN length(btrim(proof->>'name')) BETWEEN 1 AND 120
              AND proof->>'name' !~ '[[:cntrl:]@]' THEN btrim(proof->>'name')
              ELSE 'Plex account ' || NEW.plex_account_id::text END;
        NEW.seerr_user_id := NULL;
        NEW.expires_at := least(NEW.expires_at, now() + interval '1 hour');
    ELSE
        IF a.allowed IS NOT TRUE OR a.source = 'plex' THEN
            RAISE EXCEPTION 'This Plex account has no viewer access' USING ERRCODE = '28000';
        END IF;
        NEW.viewer_generation := a.generation;
        NEW.seerr_user_id := a.seerr_user_id;
        NEW.display_name := a.display_name;
        NEW.expires_at := least(NEW.expires_at, now() + interval '30 days');
    END IF;
    RETURN NEW;
END $$;

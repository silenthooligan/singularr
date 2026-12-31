-- Routing and viewer grants remain independent of approval settings. Keep the rules at
-- submission so a queue delay cannot grant a viewer a more permissive policy.
CREATE TABLE public.request_approval_versions (
    revision bigint PRIMARY KEY CHECK (revision > 0),
    enabled boolean NOT NULL,
    policy jsonb NOT NULL CHECK (jsonb_typeof(policy) = 'object'),
    saved_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
INSERT INTO public.request_approval_versions(revision, enabled, policy)
VALUES (1, false, '{"defaults":{}}');
CREATE TABLE public.request_approval_current (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    revision bigint NOT NULL REFERENCES public.request_approval_versions(revision)
);
INSERT INTO public.request_approval_current(revision) VALUES (1);
REVOKE ALL ON TABLE request_approval_versions FROM PUBLIC;
REVOKE ALL ON TABLE request_approval_current FROM PUBLIC;

ALTER TABLE public.request_intents
    ADD COLUMN approval_revision bigint REFERENCES public.request_approval_versions(revision),
    ADD COLUMN portal_revision bigint;
-- Existing undecided receipts follow the pre-upgrade rules. A policy change ends eligibility
-- for automatic approval, including an off/on change back to the original settings.
UPDATE public.request_intents SET approval_revision=1,
    portal_revision=(SELECT revision FROM public.request_portal_policy)
WHERE seerr_user_id IS NULL AND state IN ('new','shadow');

-- Run before the session trigger takes the viewer lock. Portal inserts can supply neither
-- revision. Both are sampled from the same database as the viewer and held through commit.
CREATE FUNCTION public.bind_request_approvals() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    SELECT revision INTO STRICT NEW.portal_revision FROM public.request_portal_policy FOR SHARE;
    SELECT revision INTO STRICT NEW.approval_revision FROM public.request_approval_current FOR SHARE;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION public.bind_request_approvals() FROM PUBLIC;
CREATE TRIGGER request_intents_bind_approvals BEFORE INSERT ON public.request_intents
    FOR EACH ROW EXECUTE FUNCTION public.bind_request_approvals();

-- Used both when finding work and immediately before committing an automatic approval.
CREATE VIEW public.request_automatic_intents AS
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
REVOKE ALL ON TABLE request_automatic_intents FROM PUBLIC;

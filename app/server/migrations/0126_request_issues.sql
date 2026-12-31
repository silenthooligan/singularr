-- Reports stay on a single admitted viewer's own delivered or failed receipt.
-- Categories are fixed. No file paths, free text or arbitrary recipients.
CREATE TABLE public.request_issues (
    id bigserial PRIMARY KEY,
    intent_id bigint NOT NULL REFERENCES public.request_intents(id),
    category text NOT NULL CHECK(category IN ('video','audio','subtitles','wrongTitle','missing')),
    reported_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    announced_at timestamptz,
    resolved_at timestamptz
);
CREATE UNIQUE INDEX request_issues_one_open ON public.request_issues(intent_id) WHERE resolved_at IS NULL;
REVOKE ALL ON TABLE public.request_issues FROM PUBLIC;
CREATE VIEW public.face_request_issues WITH (security_barrier) AS
SELECT d.intent_id,t.category,t.resolved_at
FROM public.face_request_decisions d
JOIN public.native_requests n ON n.intent_id=d.intent_id AND n.state IN ('available','failed')
LEFT JOIN LATERAL (SELECT * FROM public.request_issues i WHERE i.intent_id=d.intent_id ORDER BY id DESC LIMIT 1) t ON true
WHERE NOT d.withdrawn;
REVOKE ALL ON TABLE public.face_request_issues FROM PUBLIC;

CREATE FUNCTION public.accept_request_issue() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp
    SET lock_timeout = '3s' AS $$
DECLARE
    account bigint;
BEGIN
    PERFORM revision FROM public.request_portal_policy FOR SHARE;
    SELECT plex_account_id INTO account FROM public.face_session;
    IF account IS NOT NULL THEN
        PERFORM public.lock_request_viewer(account);
        IF EXISTS (SELECT FROM public.face_request_issues f WHERE f.intent_id=NEW.intent_id
            AND (f.category IS NULL OR f.resolved_at IS NOT NULL))
          AND (SELECT count(*) FROM public.request_issues r JOIN public.request_intents i ON i.id=r.intent_id
               WHERE i.plex_account_id=account AND r.reported_at>clock_timestamp()-interval '1 hour')<10 THEN
            PERFORM pg_notify('request_intents',NEW.intent_id::text);
            RETURN NEW;
        END IF;
    END IF;
    RAISE EXCEPTION 'Unable to report this request' USING ERRCODE='28000';
END $$;
REVOKE ALL ON FUNCTION public.accept_request_issue() FROM PUBLIC;
CREATE TRIGGER issue_from_session BEFORE INSERT ON public.request_issues
    FOR EACH ROW EXECUTE FUNCTION public.accept_request_issue();

ALTER TABLE public.request_updates DROP CONSTRAINT request_updates_stage_check;
ALTER TABLE public.request_updates ADD CONSTRAINT request_updates_stage_check CHECK (stage IN
    ('created','approved','scopeChanged','declined','withdrawn','reopened','downloading',
    'importing','available','unavailable','failed','issueOpened','issueResolved'));

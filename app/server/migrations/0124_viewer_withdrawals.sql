-- A viewer can express a preference, never set the edition used for a grab.
ALTER TABLE public.request_intents ADD COLUMN preferred_edition text
    CHECK (preferred_edition IS NULL OR (kind='movie' AND seerr_user_id IS NULL
      AND preferred_edition IN ('Director''s cut','Extended','Theatrical','Unrated')));
ALTER TABLE public.request_intents ALTER COLUMN preferred_edition
    SET DEFAULT nullif(current_setting('singularr.edition_preference',true),'');

-- A viewer can reserve exactly one still undecided Singularr receipt for
-- withdrawal. The normal fenced intake worker records its event and decision.
CREATE TABLE public.request_withdrawals (
    id bigserial PRIMARY KEY,
    intent_id bigint NOT NULL UNIQUE REFERENCES public.request_intents(id),
    asked_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    settled_at timestamptz
);
REVOKE ALL ON TABLE request_withdrawals FROM PUBLIC;

-- Return only personal, immutable facts at decision time. An account may
-- have been relinked, migrated or revoked since a receipt was submitted.
CREATE VIEW public.face_request_decisions WITH (security_barrier) AS
SELECT i.id AS intent_id, w.intent_id IS NOT NULL AS withdrawn,
       w.intent_id IS NULL AND i.state='shadow' AND n.status='requested'
         AND NOT i.owner_declined AND NOT EXISTS (
           SELECT FROM public.episode_fulfillments f WHERE f.intent_id=i.id
         ) AS can_withdraw,
       i.outcome#>>'{policy,verdict}' AS verdict,
       i.outcome#>>'{policy,charge}' AS charged,
       i.outcome#>>'{policy,remainingAfter}' AS remaining,
       i.outcome#>>'{policy,quota,days}' AS days,
       i.outcome#>>'{policy,seasonsPerShow}' AS season_cap,
       i.preferred_edition, (SELECT coalesce(n2.approved_edition,
              CASE WHEN i.preferred_edition IS NOT NULL THEN 'Any edition' END)
            FROM public.native_requests n2 WHERE n2.intent_id=i.id
            AND n2.state<>'declined' AND n2.library_id IS NOT NULL) AS approved_edition,
       i.seasons AS asked,
       ARRAY(SELECT v::int FROM jsonb_array_elements_text(
           CASE WHEN jsonb_typeof(i.outcome #> '{gate,approved}')='array'
           THEN i.outcome #> '{gate,approved}' ELSE '[]'::jsonb END) v
           WHERE v ~ '^[0-9]{1,6}$') AS kept
FROM public.request_intents i
JOIN public.face_session s ON s.plex_account_id=i.plex_account_id
JOIN public.request_viewer_access a ON a.plex_account_id=i.plex_account_id AND a.allowed
     AND a.generation=i.viewer_generation AND a.seerr_user_id IS NULL
JOIN public.request_portal_policy p ON p.revision=i.portal_revision
JOIN public.native_request_states n ON n.id=i.id
LEFT JOIN public.request_withdrawals w ON w.intent_id=i.id
WHERE i.seerr_user_id IS NULL;
REVOKE ALL ON TABLE face_request_decisions FROM PUBLIC;

CREATE FUNCTION public.accept_request_withdrawal() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp
    SET lock_timeout = '3s' AS $$
DECLARE
    account bigint;
BEGIN
    PERFORM revision FROM public.request_portal_policy FOR SHARE;
    SELECT plex_account_id INTO account FROM public.face_session;
    IF account IS NOT NULL THEN
        PERFORM public.lock_request_viewer(account);
        PERFORM i.id FROM public.request_intents i
            WHERE i.id=NEW.intent_id AND i.plex_account_id=account
            AND i.seerr_user_id IS NULL FOR UPDATE;
        IF FOUND AND EXISTS (SELECT FROM public.face_request_decisions d
            WHERE d.intent_id=NEW.intent_id AND d.can_withdraw) THEN
            PERFORM pg_notify('request_intents',NEW.intent_id::text);
            RETURN NEW;
        END IF;
    END IF;
    RAISE EXCEPTION 'Request is no longer waiting for this viewer' USING ERRCODE='28000';
END $$;
REVOKE ALL ON FUNCTION public.accept_request_withdrawal() FROM PUBLIC;
CREATE TRIGGER withdrawal_from_session BEFORE INSERT ON public.request_withdrawals
    FOR EACH ROW EXECUTE FUNCTION public.accept_request_withdrawal();

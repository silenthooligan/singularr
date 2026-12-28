-- Only a dedicated, owner-configured channel and a proof entered by the
-- signed-in recipient can enable mail. No address, secret or PIN is copied.
CREATE TABLE public.request_recipients (
    id bigserial PRIMARY KEY,
    plex_account_id bigint NOT NULL UNIQUE,
    generation bigint NOT NULL,
    portal_revision bigint NOT NULL,
    channel_id bigint NOT NULL UNIQUE REFERENCES public.notification_channels(id) ON DELETE CASCADE,
    channel_revision timestamptz NOT NULL,
    proof_hash text,
    expires_at timestamptz NOT NULL,
    verified_at timestamptz,
    decisions boolean NOT NULL DEFAULT false,
    availability boolean NOT NULL DEFAULT false,
    decision_revision bigint NOT NULL DEFAULT 1,
    availability_revision bigint NOT NULL DEFAULT 1,
    changed_at timestamptz NOT NULL DEFAULT now(),
    CHECK ((verified_at IS NULL AND proof_hash IS NOT NULL AND NOT decisions AND NOT availability)
        OR (verified_at IS NOT NULL AND proof_hash IS NULL))
);
REVOKE ALL ON TABLE request_recipients FROM PUBLIC;

CREATE VIEW public.request_current_recipients AS
SELECT r.* FROM public.request_recipients r
JOIN public.request_viewer_access a ON a.plex_account_id=r.plex_account_id
    AND a.allowed AND a.generation=r.generation AND a.seerr_user_id IS NULL
JOIN public.request_portal_policy p ON p.revision=r.portal_revision
JOIN public.notification_channels c ON c.id=r.channel_id AND c.updated_at=r.channel_revision
    AND c.type='email' AND c.enabled AND cardinality(c.events)=0
    AND c.destination_by LIKE 'user:%' AND c.updated_by LIKE 'user:%';
REVOKE ALL ON TABLE request_current_recipients FROM PUBLIC;

CREATE VIEW public.face_request_mail WITH (security_barrier) AS
SELECT r.id, r.verified_at IS NOT NULL AS verified, r.decisions, r.availability
FROM public.request_current_recipients r JOIN public.face_session s USING (plex_account_id)
WHERE r.verified_at IS NOT NULL OR r.expires_at>clock_timestamp();
REVOKE ALL ON TABLE face_request_mail FROM PUBLIC;

-- Each receipt and delivery claim has a stable number across retries.
-- An unconfirmed SMTP handoff is never automatically sent a second time.
CREATE TABLE public.request_updates (
    id bigserial PRIMARY KEY,
    event_id bigint NOT NULL,
    intent_id bigint NOT NULL REFERENCES public.request_intents(id) ON DELETE CASCADE,
    stage text NOT NULL CHECK (stage IN ('created','approved','scopeChanged','declined',
         'withdrawn','reopened','downloading','importing','available','unavailable','failed')),
    happened_at timestamptz NOT NULL,
    decision text,
    recipient_id bigint,
    consent_revision bigint,
    mail_state text NOT NULL DEFAULT 'off' CHECK (mail_state IN
         ('off','pending','uncertain','sent','refused','cancelled')),
    attempts int NOT NULL DEFAULT 0,
    attempted_at timestamptz,
    UNIQUE (event_id,stage)
);
REVOKE ALL ON TABLE request_updates FROM PUBLIC;
CREATE INDEX request_updates_by_intent ON public.request_updates(intent_id,id DESC);
CREATE INDEX request_updates_waiting ON public.request_updates(id) WHERE mail_state='pending';

-- Keep a safe, allowlisted projection for the portal. Neither raw errors
-- nor operator notes, destinations, viewer IDs or transport details appear.
CREATE VIEW public.request_update_details AS
SELECT u.id,u.event_id,u.intent_id,u.stage,u.happened_at,u.mail_state,u.attempts,u.attempted_at,
       i.kind,i.tmdb_id,i.title,i.is_4k,i.episode_number,i.seasons,
       ARRAY(SELECT v::int FROM jsonb_array_elements_text(
           CASE WHEN jsonb_typeof(i.outcome #> '{gate,approved}')='array'
           THEN i.outcome #> '{gate,approved}' ELSE '[]'::jsonb END) v
           WHERE v ~ '^[0-9]{1,6}$') AS kept,
       u.decision
FROM public.request_updates u JOIN public.request_intents i ON i.id=u.intent_id;
REVOKE ALL ON TABLE request_update_details FROM PUBLIC;

CREATE VIEW public.face_request_updates WITH (security_barrier) AS
SELECT d.id,d.intent_id,d.stage,d.happened_at,d.kind,d.tmdb_id,d.title,d.is_4k,d.episode_number,
       d.seasons,d.kept,d.decision
FROM public.request_update_details d
JOIN public.request_intents i ON i.id=d.intent_id
JOIN public.face_session s ON s.plex_account_id=i.plex_account_id
JOIN public.request_viewer_access a ON a.plex_account_id=i.plex_account_id AND a.allowed
     AND a.generation=i.viewer_generation AND a.seerr_user_id IS NULL
JOIN public.request_portal_policy p ON p.revision=i.portal_revision
WHERE i.seerr_user_id IS NULL;
REVOKE ALL ON TABLE face_request_updates FROM PUBLIC;

-- Resolve preferences only at event time. A later enrollment cannot send history.
CREATE FUNCTION public.record_request_update() RETURNS trigger
    LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    req record;
    stages text[];
    item text;
    recipient bigint;
    consent bigint;
    prior text;
    after_state text;
BEGIN
    SELECT i.id,i.plex_account_id,i.viewer_generation,i.portal_revision,i.outcome
      INTO req FROM public.request_intents i WHERE i.id=NEW.subject_id::bigint
      AND i.seerr_user_id IS NULL;
    IF NOT FOUND THEN RETURN NULL; END IF;
    IF NEW.kind='request_intent_shadowed' THEN
        stages := CASE NEW.body->>'gate'
            WHEN 'decline' THEN ARRAY['created','declined']
            WHEN 'trim' THEN ARRAY['created','scopeChanged']
            ELSE ARRAY['created'] END;
    ELSIF NEW.kind='episode_request_approved' THEN
        stages := ARRAY['approved'];
    ELSIF NEW.kind='episode_import_requested' THEN
        stages := ARRAY['importing'];
    ELSIF NEW.kind='episode_plex_checked' THEN
        stages := ARRAY[CASE WHEN NEW.body->'available'='true'::jsonb THEN 'available' ELSE 'unavailable' END];
    ELSIF NEW.kind='request_intent_failed' THEN
        stages := ARRAY['created','failed'];
    ELSE
        prior := NEW.body->>'from';
        after_state := NEW.body->>'to';
        IF after_state IS NOT DISTINCT FROM prior THEN RETURN NULL; END IF;
        IF prior='available' AND after_state NOT IN ('withdrawn','declined') THEN
            after_state := 'unavailable';
        ELSIF after_state='approved' AND prior IS DISTINCT FROM 'requested' THEN
            after_state := 'reopened';
        END IF;
        IF after_state IS NULL OR after_state NOT IN ('approved','declined','withdrawn','available',
                'unavailable','failed','reopened','downloading','importing') THEN RETURN NULL; END IF;
        stages := ARRAY[after_state];
    END IF;
    FOREACH item IN ARRAY stages LOOP
        SELECT r.id,CASE WHEN item IN ('available','unavailable','failed')
                 THEN r.availability_revision ELSE r.decision_revision END
          INTO recipient,consent FROM public.request_current_recipients r
        WHERE r.plex_account_id=req.plex_account_id AND r.generation=req.viewer_generation
            AND r.portal_revision=req.portal_revision AND r.verified_at IS NOT NULL
            AND CASE WHEN item IN ('available','unavailable','failed') THEN r.availability
                     WHEN item IN ('approved','scopeChanged','declined','withdrawn') THEN r.decisions
                     ELSE false END;
        INSERT INTO public.request_updates(event_id,intent_id,stage,happened_at,decision,recipient_id,consent_revision,mail_state)
        VALUES (NEW.id,req.id,item,NEW.at,
            CASE WHEN item='approved' AND NEW.actor='requests:auto' THEN 'automaticApproval'
                 WHEN NEW.kind='request_intent_shadowed' AND item IN ('declined','scopeChanged') THEN
                    CASE WHEN req.outcome #> '{policy,reasons}' ? 'rollingLimit' THEN 'rollingLimit'
                         WHEN req.outcome #> '{policy,reasons}' ? 'seasonLimit' THEN 'seasonLimit'
                         WHEN req.outcome #> '{policy,reasons}' ? 'alreadyHeld' THEN 'alreadyHeld'
                         WHEN req.outcome #> '{policy,reasons}' ? 'disabled' THEN 'disabled'
                    END
            END,recipient,consent,CASE WHEN recipient IS NULL THEN 'off' ELSE 'pending' END)
        ON CONFLICT (event_id,stage) DO NOTHING;
    END LOOP;
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION public.record_request_update() FROM PUBLIC;
CREATE TRIGGER request_updates_from_event AFTER INSERT ON public.events
    FOR EACH ROW WHEN (NEW.subject_type='request_intent' AND NEW.subject_id ~ '^[0-9]{1,18}$'
       AND NEW.kind IN ('request_intent_shadowed','request_intent_failed','request_status_changed',
          'episode_request_approved','episode_import_requested','episode_plex_checked'))
    EXECUTE FUNCTION public.record_request_update();

-- No raw proof is persisted. This is an insert-only interface like request_sessions.
CREATE TABLE public.request_mail_choices (
    id bigserial PRIMARY KEY,
    recipient bigint,
    proof text,
    decisions boolean,
    availability boolean
);
REVOKE ALL ON TABLE request_mail_choices FROM PUBLIC;
CREATE FUNCTION public.choose_request_mail() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    account bigint;
BEGIN
    SELECT plex_account_id INTO account FROM public.face_session;
    IF account IS NULL THEN RAISE EXCEPTION 'Sign in again' USING ERRCODE='28000'; END IF;
    PERFORM public.lock_request_viewer(account);
    UPDATE public.request_recipients r SET
        verified_at=coalesce(r.verified_at,clock_timestamp()), proof_hash=NULL,
        decision_revision=r.decision_revision+(NEW.decisions<>r.decisions)::int,
        availability_revision=r.availability_revision+(NEW.availability<>r.availability)::int,
        decisions=NEW.decisions, availability=NEW.availability, changed_at=clock_timestamp()
    WHERE r.id=NEW.recipient AND r.plex_account_id=account
      AND EXISTS (SELECT FROM public.face_request_mail m WHERE m.id=r.id)
      AND ((r.verified_at IS NOT NULL AND NEW.proof IS NULL)
        OR (r.verified_at IS NULL AND r.expires_at>clock_timestamp()
            AND NEW.proof ~ '^[0-9a-f]{32}$'
            AND r.proof_hash=encode(sha256(convert_to(NEW.proof,'UTF8')),'hex')));
    IF NOT FOUND THEN RAISE EXCEPTION 'Check your code or request another' USING ERRCODE='28000'; END IF;
    UPDATE public.request_updates SET mail_state='cancelled'
    WHERE recipient_id=NEW.recipient AND mail_state IN ('pending','refused')
       AND NOT CASE WHEN stage IN ('available','unavailable','failed') THEN NEW.availability ELSE NEW.decisions END;
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION public.choose_request_mail() FROM PUBLIC;
CREATE TRIGGER request_mail_for_session BEFORE INSERT ON public.request_mail_choices
    FOR EACH ROW EXECUTE FUNCTION public.choose_request_mail();

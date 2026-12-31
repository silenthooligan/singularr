-- A person's own devices, told about their own requests (Web Push). A device is turned on by the
-- person signed in on it. It stays theirs only as long as their access is the one it was turned
-- on with, as an address for request email does.
CREATE TABLE public.request_devices (
    id bigserial PRIMARY KEY,
    plex_account_id bigint NOT NULL,
    generation bigint NOT NULL,
    portal_revision bigint NOT NULL,
    name text NOT NULL CHECK (length(name) BETWEEN 1 AND 80 AND name !~ '[[:cntrl:]]'),
    -- What the browser's subscription holds. The address is a secret: no view shows it.
    endpoint text NOT NULL CHECK (length(endpoint) <= 2048 AND endpoint ~ '^https://[!-~]+$'),
    p256dh text NOT NULL CHECK (p256dh ~ '^[A-Za-z0-9_=-]{80,100}$'),
    auth text NOT NULL CHECK (auth ~ '^[A-Za-z0-9_=-]{16,40}$'),
    -- The request site's address: whom a push service's operator may ask.
    origin text NOT NULL CHECK (length(origin) <= 300 AND origin ~ '^https?://[!-~]+$'),
    -- The SHA-256 of the address: how a browser finds itself in the list.
    mark text NOT NULL UNIQUE CHECK (mark ~ '^[0-9a-f]{64}$'),
    created_at timestamptz NOT NULL DEFAULT now(),
    announced_at timestamptz,
    tested_at timestamptz,
    -- How the last notice ended.
    last_at timestamptz,
    last_ok boolean
);
REVOKE ALL ON TABLE request_devices FROM PUBLIC;
CREATE INDEX request_devices_by_person ON public.request_devices(plex_account_id, created_at DESC);

CREATE VIEW public.request_current_devices AS
SELECT d.* FROM public.request_devices d
JOIN public.request_viewer_access a ON a.plex_account_id=d.plex_account_id
    AND a.allowed AND a.generation=d.generation AND a.seerr_user_id IS NULL
JOIN public.request_portal_policy p ON p.revision=d.portal_revision;
REVOKE ALL ON TABLE request_current_devices FROM PUBLIC;

CREATE VIEW public.face_request_devices WITH (security_barrier) AS
SELECT d.id, d.name, d.mark, d.created_at, d.last_at, d.last_ok
FROM public.request_current_devices d JOIN public.face_session s USING (plex_account_id);
REVOKE ALL ON TABLE face_request_devices FROM PUBLIC;

-- What a browser subscribes a device with: the public half, for a person whose requests are
-- Singularr's own. Anyone else has no updates here, so nothing to be told.
CREATE VIEW public.face_push_key WITH (security_barrier) AS
SELECT k.public_key FROM public.push_signing_key k
WHERE EXISTS (SELECT FROM public.face_session s
    JOIN public.request_viewer_access a ON a.plex_account_id=s.plex_account_id
    WHERE a.allowed AND a.seerr_user_id IS NULL);
REVOKE ALL ON TABLE face_push_key FROM PUBLIC;

-- The notices that wait to be sent. One that ended is gone from here. A row with no update is a
-- message to say that the device is on, or a test.
CREATE TABLE public.request_device_notices (
    id bigserial PRIMARY KEY,
    device_id bigint NOT NULL REFERENCES public.request_devices(id) ON DELETE CASCADE,
    update_id bigint REFERENCES public.request_updates(id) ON DELETE CASCADE,
    attempts int NOT NULL DEFAULT 0,
    created_at timestamptz NOT NULL DEFAULT now(),
    next_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (device_id, update_id)
);
REVOKE ALL ON TABLE request_device_notices FROM PUBLIC;
CREATE INDEX request_device_notices_due ON public.request_device_notices(next_at, id);
CREATE INDEX request_device_notices_by_update ON public.request_device_notices(update_id);

-- The updates a person is told about: the end of the wait for an answer, for the title and for a
-- reported problem. An approval by rule is not one: it comes with the request itself.
CREATE FUNCTION public.request_update_told(stage text, decision text) RETURNS boolean
    LANGUAGE sql IMMUTABLE SET search_path = pg_catalog, pg_temp AS $$
    SELECT stage IN ('available','declined','scopeChanged','issueResolved')
        OR (stage='approved' AND decision IS DISTINCT FROM 'automaticApproval')
$$;
REVOKE ALL ON FUNCTION public.request_update_told(text,text) FROM PUBLIC;

-- Only the devices that are on at the update get it: turning one on never sends what was before.
CREATE FUNCTION public.queue_request_notices() RETURNS trigger
    LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF public.request_update_told(NEW.stage,NEW.decision) THEN
        INSERT INTO public.request_device_notices(device_id,update_id)
        SELECT d.id,NEW.id FROM public.request_current_devices d
        JOIN public.request_intents i ON i.id=NEW.intent_id AND i.seerr_user_id IS NULL
            AND i.plex_account_id=d.plex_account_id AND i.viewer_generation=d.generation
            AND i.portal_revision=d.portal_revision
        ON CONFLICT (device_id,update_id) DO NOTHING;
    END IF;
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION public.queue_request_notices() FROM PUBLIC;
CREATE TRIGGER request_notices_from_update AFTER INSERT ON public.request_updates
    FOR EACH ROW EXECUTE FUNCTION public.queue_request_notices();

-- What the signed-in person does with a device. An insert-only interface as
-- request_mail_choices is: no row of it is kept.
CREATE TABLE public.request_device_choices (
    id bigserial PRIMARY KEY,
    action text,
    device bigint,
    name text,
    endpoint text,
    p256dh text,
    auth text,
    origin text
);
REVOKE ALL ON TABLE request_device_choices FROM PUBLIC;
CREATE FUNCTION public.choose_request_device() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp
    SET lock_timeout = '3s' AS $$
DECLARE
    account bigint;
    access bigint;
    policy bigint;
    chosen bigint;
BEGIN
    SELECT revision INTO policy FROM public.request_portal_policy FOR SHARE;
    SELECT plex_account_id INTO account FROM public.face_session;
    IF account IS NOT NULL THEN
        PERFORM public.lock_request_viewer(account);
        SELECT a.generation INTO access FROM public.request_viewer_access a
            JOIN public.face_session s ON s.plex_account_id=a.plex_account_id
            WHERE a.allowed AND a.seerr_user_id IS NULL;
    END IF;
    IF access IS NULL OR policy IS NULL THEN
        RAISE EXCEPTION 'Sign in again' USING ERRCODE='28000';
    END IF;
    IF NEW.action='on' THEN
        -- One browser is one device, whoever is signed in on it: it moves to the person who
        -- turns it on, with nothing that waited for the one before.
        INSERT INTO public.request_devices AS d
            (plex_account_id,generation,portal_revision,name,endpoint,p256dh,auth,origin,mark)
        VALUES (account,access,policy,NEW.name,NEW.endpoint,NEW.p256dh,NEW.auth,NEW.origin,
            encode(sha256(convert_to(NEW.endpoint,'UTF8')),'hex'))
        ON CONFLICT (mark) DO UPDATE SET plex_account_id=excluded.plex_account_id,
            generation=excluded.generation,portal_revision=excluded.portal_revision,
            name=excluded.name,p256dh=excluded.p256dh,auth=excluded.auth,origin=excluded.origin,
            created_at=clock_timestamp(),announced_at=NULL,tested_at=NULL,last_at=NULL,last_ok=NULL
        RETURNING d.id INTO chosen;
        DELETE FROM public.request_device_notices WHERE device_id=chosen;
        -- Ten for one person. The ones turned on first make room.
        DELETE FROM public.request_devices WHERE id IN (
            SELECT o.id FROM public.request_devices o WHERE o.plex_account_id=account AND o.id<>chosen
            ORDER BY o.created_at DESC,o.id DESC OFFSET 9);
        INSERT INTO public.request_device_notices(device_id) VALUES (chosen);
    ELSIF NEW.action='off' THEN
        DELETE FROM public.request_devices WHERE id=NEW.device AND plex_account_id=account;
    ELSIF NEW.action='test' THEN
        UPDATE public.request_devices SET tested_at=clock_timestamp()
        WHERE id=NEW.device AND plex_account_id=account AND generation=access
            AND portal_revision=policy
            AND (tested_at IS NULL OR tested_at<clock_timestamp()-interval '10 seconds')
        RETURNING id INTO chosen;
        IF chosen IS NULL THEN
            RAISE EXCEPTION 'This device cannot be sent a test now' USING ERRCODE='28000';
        END IF;
        INSERT INTO public.request_device_notices(device_id) VALUES (chosen);
    ELSE
        RAISE EXCEPTION 'Not a choice for a device' USING ERRCODE='22023';
    END IF;
    PERFORM pg_notify('request_intents','device');
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION public.choose_request_device() FROM PUBLIC;
CREATE TRIGGER request_device_for_session BEFORE INSERT ON public.request_device_choices
    FOR EACH ROW EXECUTE FUNCTION public.choose_request_device();

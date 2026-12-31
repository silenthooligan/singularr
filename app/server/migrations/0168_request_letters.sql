-- Email to the people who request, with nothing to set up for each of them: the address comes
-- with a person's Plex sign-in, and the owner says once which updates are told and how.

-- One row: the owner's rules for what a person is told about their own request.
CREATE TABLE public.request_letter_settings (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    -- The email channel whose mail server sends the letters. None: no letters.
    channel_id bigint REFERENCES public.notification_channels(id) ON DELETE SET NULL,
    -- The kinds of update told by email, and those told on a person's devices.
    letters text[] NOT NULL DEFAULT '{approved,scopeChanged,declined,available,issueResolved}',
    notices text[] NOT NULL DEFAULT '{approved,scopeChanged,declined,available,issueResolved}',
    look text NOT NULL DEFAULT 'poster' CHECK (look IN ('poster','compact','plain','own')),
    own_html text CHECK (octet_length(own_html) <= 65536),
    words jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(words)='object'),
    -- What the request site seals an address with. The private half is derived from the
    -- installation's key and never stored.
    public_key bytea CHECK (octet_length(public_key)=32),
    revision bigint NOT NULL DEFAULT 1,
    updated_at timestamptz NOT NULL DEFAULT now(),
    updated_by text,
    CHECK (letters <@ '{created,approved,automatic,scopeChanged,declined,available,failed,unavailable,issueResolved}'::text[]),
    CHECK (notices <@ '{created,approved,automatic,scopeChanged,declined,available,failed,unavailable,issueResolved}'::text[])
);
REVOKE ALL ON TABLE request_letter_settings FROM PUBLIC;
INSERT INTO public.request_letter_settings DEFAULT VALUES;

-- The mail server the letters go out by: a channel that the owner made and that is on.
CREATE VIEW public.request_letter_server AS
SELECT s.public_key, s.letters, c.id AS channel_id
FROM public.request_letter_settings s JOIN public.notification_channels c ON c.id=s.channel_id
WHERE s.public_key IS NOT NULL AND c.type='email' AND c.enabled
    AND c.destination_by LIKE 'user:%' AND c.updated_by LIKE 'user:%';
REVOKE ALL ON TABLE request_letter_server FROM PUBLIC;

-- A person's address, sealed: the request site writes it and cannot read it back. It stays
-- theirs only as long as their access is the one they signed in with.
CREATE TABLE public.request_addresses (
    plex_account_id bigint PRIMARY KEY,
    generation bigint NOT NULL,
    portal_revision bigint NOT NULL,
    sealed bytea NOT NULL CHECK (octet_length(sealed) BETWEEN 50 AND 512),
    -- The first letter and the domain, so that the person knows which address it is.
    shown text NOT NULL CHECK (length(shown) BETWEEN 3 AND 260 AND shown !~ '[[:cntrl:]]'),
    -- The request site's address: where a letter's links lead.
    origin text NOT NULL CHECK (length(origin) <= 300 AND origin ~ '^https?://[!-~]+$'),
    decisions boolean NOT NULL DEFAULT true,
    ready boolean NOT NULL DEFAULT true,
    saved_at timestamptz NOT NULL DEFAULT now()
);
REVOKE ALL ON TABLE request_addresses FROM PUBLIC;

CREATE VIEW public.request_current_addresses AS
SELECT d.* FROM public.request_addresses d
JOIN public.request_viewer_access a ON a.plex_account_id=d.plex_account_id
    AND a.allowed AND a.generation=d.generation AND a.seerr_user_id IS NULL
JOIN public.request_portal_policy p ON p.revision=d.portal_revision;
REVOKE ALL ON TABLE request_current_addresses FROM PUBLIC;

-- What a kind of update is called in the rules, and which of a person's two choices covers it.
CREATE FUNCTION public.request_update_kind(stage text, decision text) RETURNS text
    LANGUAGE sql IMMUTABLE SET search_path = pg_catalog, pg_temp AS $$
    SELECT CASE WHEN stage='approved' AND decision='automaticApproval' THEN 'automatic' ELSE stage END
$$;
REVOKE ALL ON FUNCTION public.request_update_kind(text,text) FROM PUBLIC;
CREATE FUNCTION public.request_kind_is_ready(kind text) RETURNS boolean
    LANGUAGE sql IMMUTABLE SET search_path = pg_catalog, pg_temp AS $$
    SELECT kind IN ('available','unavailable','failed')
$$;
REVOKE ALL ON FUNCTION public.request_kind_is_ready(text) FROM PUBLIC;

-- One row for a signed-in person whose requests are Singularr's own, when letters are sent.
CREATE VIEW public.face_request_letters WITH (security_barrier) AS
SELECT v.public_key, d.shown, d.decisions, d.ready,
    -- Not by request_kind_is_ready: who reads a view needs the right to every function in it.
    NOT v.letters <@ '{available,unavailable,failed}'::text[] AS tells_decisions,
    v.letters && '{available,unavailable,failed}'::text[] AS tells_ready
FROM public.face_session s
JOIN public.request_viewer_access a ON a.plex_account_id=s.plex_account_id
    AND a.allowed AND a.seerr_user_id IS NULL
CROSS JOIN public.request_letter_server v
LEFT JOIN public.request_current_addresses d ON d.plex_account_id=s.plex_account_id;
REVOKE ALL ON TABLE face_request_letters FROM PUBLIC;

-- The letters, one for an update at most. A letter is marked uncertain before it is handed to
-- the mail server: what is not known to have been refused is never sent a second time.
CREATE TABLE public.request_letters (
    id bigserial PRIMARY KEY,
    update_id bigint NOT NULL UNIQUE REFERENCES public.request_updates(id) ON DELETE CASCADE,
    plex_account_id bigint NOT NULL,
    state text NOT NULL DEFAULT 'pending'
        CHECK (state IN ('pending','uncertain','sent','refused','cancelled')),
    attempts int NOT NULL DEFAULT 0,
    next_at timestamptz NOT NULL DEFAULT now(),
    attempted_at timestamptz,
    -- The owner's own template could not be used, so a shipped one went out.
    fell_back boolean NOT NULL DEFAULT false
);
REVOKE ALL ON TABLE request_letters FROM PUBLIC;
CREATE INDEX request_letters_due ON public.request_letters(next_at, id) WHERE state='pending';
CREATE INDEX request_letters_by_person ON public.request_letters(plex_account_id);

-- The owner's rules decide what is told. Only an address and a device that are there at the
-- update get it: turning one on never sends what was before. A person with an address of the
-- older kind (request_recipients) is written to there and not twice.
CREATE OR REPLACE FUNCTION public.queue_request_notices() RETURNS trigger
    LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    what text := public.request_update_kind(NEW.stage,NEW.decision);
BEGIN
    IF EXISTS (SELECT FROM public.request_letter_settings WHERE what=ANY(notices)) THEN
        INSERT INTO public.request_device_notices(device_id,update_id)
        SELECT d.id,NEW.id FROM public.request_current_devices d
        JOIN public.request_intents i ON i.id=NEW.intent_id AND i.seerr_user_id IS NULL
            AND i.plex_account_id=d.plex_account_id AND i.viewer_generation=d.generation
            AND i.portal_revision=d.portal_revision
        ON CONFLICT (device_id,update_id) DO NOTHING;
    END IF;
    IF NEW.recipient_id IS NULL
        AND EXISTS (SELECT FROM public.request_letter_server WHERE what=ANY(letters)) THEN
        INSERT INTO public.request_letters(update_id,plex_account_id)
        SELECT NEW.id,d.plex_account_id FROM public.request_current_addresses d
        JOIN public.request_intents i ON i.id=NEW.intent_id AND i.seerr_user_id IS NULL
            AND i.plex_account_id=d.plex_account_id AND i.viewer_generation=d.generation
            AND i.portal_revision=d.portal_revision
        WHERE CASE WHEN public.request_kind_is_ready(what) THEN d.ready ELSE d.decisions END
            AND NOT EXISTS (SELECT FROM public.request_current_recipients r
                WHERE r.plex_account_id=d.plex_account_id AND r.verified_at IS NOT NULL)
        ON CONFLICT (update_id) DO NOTHING;
    END IF;
    RETURN NULL;
END $$;

-- The owner's list says how a letter ended, whichever way it went.
CREATE OR REPLACE VIEW public.request_update_details AS
SELECT u.id,u.event_id,u.intent_id,u.stage,u.happened_at,
       coalesce(l.state,u.mail_state) AS mail_state,
       coalesce(l.attempts,u.attempts) AS attempts,
       coalesce(l.attempted_at,u.attempted_at) AS attempted_at,
       i.kind,i.tmdb_id,i.title,i.is_4k,i.episode_number,i.seasons,
       ARRAY(SELECT v::int FROM jsonb_array_elements_text(
           CASE WHEN jsonb_typeof(i.outcome #> '{gate,approved}')='array'
           THEN i.outcome #> '{gate,approved}' ELSE '[]'::jsonb END) v
           WHERE v ~ '^[0-9]{1,6}$') AS kept,
       u.decision
FROM public.request_updates u JOIN public.request_intents i ON i.id=u.intent_id
LEFT JOIN public.request_letters l ON l.update_id=u.id;

-- What the signed-in person does with their letters. An insert-only interface as
-- request_device_choices is: no row of it is kept.
CREATE TABLE public.request_letter_choices (
    id bigserial PRIMARY KEY,
    action text,
    sealed bytea,
    shown text,
    origin text,
    decisions boolean,
    ready boolean
);
REVOKE ALL ON TABLE request_letter_choices FROM PUBLIC;
CREATE FUNCTION public.choose_request_letters() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp
    SET lock_timeout = '3s' AS $$
DECLARE
    account bigint;
    access bigint;
    policy bigint;
BEGIN
    SELECT revision INTO policy FROM public.request_portal_policy FOR SHARE;
    SELECT plex_account_id INTO account FROM public.face_session;
    IF account IS NOT NULL THEN
        PERFORM public.lock_request_viewer(account);
        SELECT a.generation INTO access FROM public.request_viewer_access a
            JOIN public.face_session s ON s.plex_account_id=a.plex_account_id
            WHERE a.allowed AND a.seerr_user_id IS NULL;
    END IF;
    IF access IS NULL OR policy IS NULL OR NOT EXISTS (SELECT FROM public.request_letter_server) THEN
        RAISE EXCEPTION 'Sign in again' USING ERRCODE='28000';
    END IF;
    IF NEW.action='address' THEN
        -- A sign-in brings the address anew. What the person chose about their mail stays.
        INSERT INTO public.request_addresses AS d
            (plex_account_id,generation,portal_revision,sealed,shown,origin)
        VALUES (account,access,policy,NEW.sealed,NEW.shown,NEW.origin)
        ON CONFLICT (plex_account_id) DO UPDATE SET generation=excluded.generation,
            portal_revision=excluded.portal_revision,sealed=excluded.sealed,shown=excluded.shown,
            origin=excluded.origin,saved_at=clock_timestamp();
    ELSIF NEW.action='choose' AND NEW.decisions IS NOT NULL AND NEW.ready IS NOT NULL THEN
        UPDATE public.request_addresses SET decisions=NEW.decisions,ready=NEW.ready
        WHERE plex_account_id=account AND generation=access AND portal_revision=policy;
        IF NOT FOUND THEN RAISE EXCEPTION 'Sign in again' USING ERRCODE='28000'; END IF;
        UPDATE public.request_letters l SET state='cancelled' FROM public.request_updates u
        WHERE u.id=l.update_id AND l.plex_account_id=account AND l.state IN ('pending','refused')
            AND NOT CASE WHEN public.request_kind_is_ready(u.stage) THEN NEW.ready ELSE NEW.decisions END;
    ELSE
        RAISE EXCEPTION 'Not a choice for email' USING ERRCODE='22023';
    END IF;
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION public.choose_request_letters() FROM PUBLIC;
CREATE TRIGGER request_letters_for_session BEFORE INSERT ON public.request_letter_choices
    FOR EACH ROW EXECUTE FUNCTION public.choose_request_letters();

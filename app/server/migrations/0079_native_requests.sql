-- Requests fulfilled by Singularr (#66): a portal request on a Native library is approved by the
-- owner, or at once for a viewer set to automatic approval, or declined with a reason. An
-- approved request monitors its scope in the Native library of its kind, is searched at once,
-- and keeps its identity, the portal intent's id, through every search, grab, import and retry.
-- Its state is the one both sides read: approved, downloading, importing, available (once the
-- media server lists every requested part), declined or failed.

-- A viewer whose requests are approved at once.
ALTER TABLE request_viewer_grants ADD COLUMN auto_approve boolean NOT NULL DEFAULT false;

-- The owner's decision on a request and its state since. No row: the request waits for the
-- owner (Requested), unless the request rules declined it.
CREATE TABLE native_requests (
    intent_id       bigint PRIMARY KEY REFERENCES request_intents (id),
    -- The Native library its scope is monitored in; none for a declined request.
    library_id      text,
    -- The scope approved: a show's seasons as the request rules approved them, or one episode.
    seasons         integer[] NOT NULL DEFAULT '{}',
    episode         integer CHECK (episode > 0),
    state           text NOT NULL CHECK (state IN (
                        'approved', 'downloading', 'importing', 'available', 'declined', 'failed')),
    -- Why it was declined, or what holds or failed its fulfillment, in product words.
    reason          text CHECK (reason IS NULL OR length(reason) BETWEEN 1 AND 500),
    decided_by      text NOT NULL,
    decided_at      timestamptz NOT NULL DEFAULT now(),
    -- A search the request asked for (its approval, Search again, a search that could not start),
    -- due from this time; cleared when that search's outcome is written.
    search_asked_at timestamptz,
    -- When its last search was taken.
    searched_at     timestamptz,
    changed_at      timestamptz NOT NULL DEFAULT now(),
    CHECK ((state = 'declined') = (library_id IS NULL)),
    CHECK (state <> 'declined' OR reason IS NOT NULL)
);
CREATE INDEX native_requests_open ON native_requests (intent_id)
    WHERE state NOT IN ('available', 'declined');
CREATE INDEX native_requests_search ON native_requests (search_asked_at)
    WHERE search_asked_at IS NOT NULL;
REVOKE ALL ON native_requests FROM PUBLIC;

-- The request a grab serves: its intent, kept through the import (`native_imports.intent_id`).
ALTER TABLE native_grabs ADD COLUMN intent_id bigint;
CREATE INDEX native_grabs_intent ON native_grabs (intent_id) WHERE intent_id IS NOT NULL;
CREATE INDEX native_imports_intent ON native_imports (intent_id) WHERE intent_id IS NOT NULL;

-- Wake the fulfillment: an approval or Search again asks for a search at once. A search asked
-- for later (one that could not start) wakes nothing: the pass that takes it is the one due then.
CREATE FUNCTION native_requests_notify() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM pg_notify('native_requests', NEW.intent_id::text);
    RETURN NULL;
END $$;
REVOKE EXECUTE ON FUNCTION native_requests_notify() FROM PUBLIC;
CREATE TRIGGER native_requests_notify AFTER INSERT OR UPDATE OF search_asked_at ON native_requests
    FOR EACH ROW WHEN (NEW.search_asked_at IS NOT NULL AND NEW.search_asked_at <= now())
    EXECUTE FUNCTION native_requests_notify();

-- An episode request the owner declined holds its episode no longer: its viewer may ask again.
ALTER TABLE request_intents ADD COLUMN owner_declined boolean NOT NULL DEFAULT false;
DROP INDEX request_intents_active_episode;
CREATE UNIQUE INDEX request_intents_active_episode ON request_intents
    (plex_account_id, tmdb_id, seasons, episode_number)
    WHERE episode_number IS NOT NULL AND state IN ('new', 'shadow') AND NOT owner_declined
      AND (outcome -> 'gate' ->> 'result') IS DISTINCT FROM 'decline';
-- Nor is it the receipt a new ask for its episode confirms: the new ask is a request of its own.
CREATE OR REPLACE FUNCTION public.reconfirm_requested_episode() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    previous public.request_intents%ROWTYPE;
BEGIN
    IF NEW.episode_number IS NULL OR NEW.episode_tmdb_id IS NULL THEN
        RETURN NEW;
    END IF;
    -- The preceding session trigger populates the account from the live cookie. Recheck
    -- that account before using the table owner's privileges to fill an existing receipt.
    IF NOT EXISTS (SELECT FROM public.face_session WHERE plex_account_id = NEW.plex_account_id) THEN
        RAISE EXCEPTION 'A current viewer session is required' USING ERRCODE = '28000';
    END IF;
    SELECT * INTO previous FROM public.request_intents
        WHERE plex_account_id=NEW.plex_account_id AND kind='show' AND NOT is_4k
          AND tmdb_id=NEW.tmdb_id AND seasons=NEW.seasons AND episode_number=NEW.episode_number
          AND state IN ('new','shadow') AND NOT owner_declined
          AND (outcome -> 'gate' ->> 'result') IS DISTINCT FROM 'decline'
        FOR UPDATE;
    IF NOT FOUND THEN
        RETURN NEW;
    END IF;
    IF (previous.episode_tmdb_id IS NOT NULL AND previous.episode_tmdb_id <> NEW.episode_tmdb_id)
       OR (previous.episode_tvdb_id IS NOT NULL AND NEW.episode_tvdb_id IS DISTINCT FROM previous.episode_tvdb_id) THEN
        RAISE EXCEPTION 'This request already identifies a different edition of the episode' USING ERRCODE = '22023';
    END IF;
    IF previous.episode_tmdb_id IS NULL OR (previous.episode_tvdb_id IS NULL AND NEW.episode_tvdb_id IS NOT NULL) THEN
        IF EXISTS (SELECT FROM public.episode_fulfillments f WHERE f.intent_id=previous.id
                   AND (f.act_id IS NOT NULL OR f.verified_source IS NOT NULL)) THEN
            RAISE EXCEPTION 'This request has already entered fulfillment' USING ERRCODE = '22023';
        END IF;
        UPDATE public.request_intents SET episode_tmdb_id=NEW.episode_tmdb_id,
            episode_tvdb_id=coalesce(previous.episode_tvdb_id,NEW.episode_tvdb_id)
            WHERE id=previous.id;
    END IF;
    RETURN NULL;
END $$;

-- A request's Native state, one for both sides: the owner's list reads it, and so does the
-- viewer's My requests. A request of a viewer without a Seerr account, of a kind an active Native
-- library takes, and not taken into the episode import through a manager, is Native: Requested
-- until the owner decides, Declined with the reason when the request rules declined it, Failed
-- when it could not be read; then the state the owner's decision and its fulfillment wrote, and
-- the scope the owner decided on (`seasons`: none until then).
CREATE VIEW native_request_states AS
SELECT i.id,
       CASE WHEN n.intent_id IS NOT NULL THEN n.state
            WHEN i.state = 'failed' THEN 'failed'
            WHEN i.outcome -> 'gate' ->> 'result' = 'decline' THEN 'declined'
            ELSE 'requested' END AS status,
       CASE WHEN n.intent_id IS NOT NULL THEN n.reason
            WHEN i.state = 'failed' THEN i.outcome ->> 'error'
            WHEN i.outcome -> 'gate' ->> 'result' = 'decline' THEN i.outcome -> 'gate' ->> 'reason'
       END AS reason,
       n.seasons
FROM request_intents i LEFT JOIN native_requests n ON n.intent_id = i.id
WHERE n.intent_id IS NOT NULL
   OR (i.seerr_user_id IS NULL AND NOT i.is_4k
       AND NOT EXISTS (SELECT FROM episode_fulfillments e WHERE e.intent_id = i.id)
       AND EXISTS (SELECT FROM defined_libraries d WHERE NOT d.archived
                   AND d.definition ->> 'kind' = i.kind
                   AND d.definition -> 'choices' ->> 'mode' = 'native'));
REVOKE ALL ON native_request_states FROM PUBLIC;

-- My requests: a Native request reads the owner's state (`native`) and the scope the owner decided
-- on, with the request rules' reason as before (a trimmed request's among them), or the owner's
-- when the owner declined it. Until the owner decides, an episode request asks its viewer to
-- confirm the episode as before: an episode import through a manager may still take it. The other
-- rows read as before.
CREATE OR REPLACE VIEW face_my_requests WITH (security_barrier) AS
SELECT 'intent'::text AS source, i.id, i.kind, i.tmdb_id, COALESCE(m.seasons, i.seasons) AS seasons,
       i.title, i.year, i.created_at AS asked_at,
       COALESCE(m.status, CASE WHEN f.state = 'declined' THEN 'requested'
                               ELSE COALESCE(f.state, i.state) END) AS status,
       CASE WHEN f.version > 0 THEN NULL ELSE i.outcome -> 'gate' ->> 'result' END AS gate,
       CASE WHEN m.status = 'declined' THEN m.reason
            WHEN f.version > 0 THEN NULL
            ELSE i.outcome -> 'gate' ->> 'reason' END AS gate_reason,
       NULL::text AS poster_path, false AS is_4k, i.episode_number,
       i.episode_number IS NOT NULL AND i.episode_tmdb_id IS NULL AND i.episode_tvdb_id IS NULL
           AND (m.id IS NULL OR m.status = 'requested') AS needs_identity,
       m.id IS NOT NULL AS native
FROM request_intents i JOIN face_session s ON s.plex_account_id = i.plex_account_id
LEFT JOIN episode_fulfillment_facts f ON f.id = i.id
LEFT JOIN native_request_states m ON m.id = i.id
UNION ALL
SELECT 'seerr'::text, r.id, r.kind, r.tmdb_id, r.seasons, m.title, m.year, r.requested_at, r.status,
       NULL, NULL, m.poster_path, r.is_4k, NULL::integer, false, false
FROM requests r JOIN face_session s ON r.site = s.site AND r.requested_by_id = s.seerr_user_id
LEFT JOIN request_media m ON m.kind = r.kind AND m.tmdb_id = r.tmdb_id;

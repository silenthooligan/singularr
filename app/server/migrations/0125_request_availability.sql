-- Keep the final delivery receipt even after the library loses a file.
-- A season's reservation is released once. Seeing the files again never
-- bills the same viewer twice or resurrects an old delivery job.
ALTER TABLE public.request_intents ADD COLUMN availability_retired boolean NOT NULL DEFAULT false;
CREATE TABLE public.request_availability (
    intent_id bigint NOT NULL REFERENCES public.native_requests(intent_id),
    season integer NOT NULL,
    episodes integer[] NOT NULL,
    library_revision bigint NOT NULL,
    observed_at timestamptz NOT NULL,
    misses smallint NOT NULL DEFAULT 0 CHECK (misses BETWEEN 0 AND 2),
    retired boolean NOT NULL DEFAULT false,
    PRIMARY KEY(intent_id,season)
);
REVOKE ALL ON TABLE public.request_availability FROM PUBLIC;

DROP INDEX request_intents_active_episode;
CREATE UNIQUE INDEX request_intents_active_episode ON request_intents
    (plex_account_id, tmdb_id, is_4k, seasons, episode_number, coalesce(target_revision,0))
    WHERE episode_number IS NOT NULL AND state IN ('new', 'shadow') AND NOT owner_declined AND NOT availability_retired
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
        WHERE plex_account_id=NEW.plex_account_id AND kind='show' AND is_4k=NEW.is_4k
          AND coalesce(target_revision,0)=coalesce(NEW.target_revision,0)
          AND tmdb_id=NEW.tmdb_id AND seasons=NEW.seasons AND episode_number=NEW.episode_number
          AND state IN ('new','shadow') AND NOT owner_declined AND NOT availability_retired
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

CREATE OR REPLACE VIEW native_request_states AS
SELECT i.id,
       CASE WHEN n.state='available' AND EXISTS (
            SELECT FROM public.request_availability h WHERE h.intent_id=i.id AND h.misses=2
       ) THEN 'removed' WHEN n.intent_id IS NOT NULL THEN n.state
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
   OR (i.seerr_user_id IS NULL
       AND NOT EXISTS (SELECT FROM episode_fulfillments e WHERE e.intent_id = i.id)
       AND EXISTS (SELECT FROM defined_libraries d WHERE NOT d.archived
                   AND d.definition ->> 'kind' = i.kind
                   AND d.definition -> 'choices' ->> 'mode' = 'native'));

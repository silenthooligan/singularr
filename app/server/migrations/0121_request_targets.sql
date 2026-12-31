-- No destination is opted in by upgrade. A route is an owner's choice of an exact
-- library definition and quality policy. It is separate from admission and approvals.
CREATE TABLE public.request_targets (
    kind text NOT NULL CHECK(kind IN ('movie','show')),
    is_4k boolean NOT NULL,
    revision bigint NOT NULL DEFAULT 1 CHECK(revision>0),
    library_id text,
    library_revision bigint,
    profile_hash text,
    CHECK ((library_id IS NULL AND library_revision IS NULL AND profile_hash IS NULL)
        OR (library_id IS NOT NULL AND library_revision IS NOT NULL AND profile_hash IS NOT NULL)),
    PRIMARY KEY(kind,is_4k)
);
INSERT INTO public.request_targets(kind,is_4k)
VALUES ('movie',false),('movie',true),('show',false),('show',true);
REVOKE ALL ON TABLE request_targets FROM PUBLIC;

ALTER TABLE public.request_intents
    DROP CONSTRAINT request_intents_is_4k_check,
    ADD COLUMN auto_checked_at timestamptz,
    -- A positive revision is a saved destination. Zero records a checked
    -- one-time selection. A null revision preserves legacy HD behavior.
    ADD COLUMN target_revision bigint,
    ADD COLUMN target_library text,
    ADD COLUMN target_library_revision bigint,
    ADD COLUMN target_profile_hash text,
    ADD CONSTRAINT request_intents_quality_target CHECK (
        NOT is_4k OR (target_library IS NOT NULL AND target_revision IS NOT NULL
            AND target_library_revision IS NOT NULL AND target_profile_hash IS NOT NULL
            AND seerr_user_id IS NULL));

-- The portal can submit only a quality and the revision offered to this viewer.
-- It cannot name a library, bypass active household rules or redirect a linked receipt.
CREATE FUNCTION public.bind_request_target() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    requested text := nullif(current_setting('singularr.request_4k',true),'');
    target record;
BEGIN
    NEW.is_4k := requested IS NOT NULL;
    IF NEW.seerr_user_id IS NOT NULL OR NOT EXISTS (
        SELECT FROM public.request_approval_versions v WHERE v.revision=NEW.approval_revision AND v.enabled
    ) THEN
        IF NEW.is_4k THEN
            RAISE EXCEPTION 'A 4K destination is unavailable' USING ERRCODE='22023';
        END IF;
        RETURN NEW;
    END IF;
    SELECT * INTO STRICT target FROM public.request_targets
        WHERE kind=NEW.kind AND is_4k=NEW.is_4k FOR SHARE;
    IF NEW.is_4k AND (target.library_id IS NULL OR requested IS DISTINCT FROM target.revision::text) THEN
        RAISE EXCEPTION 'The 4K destination changed' USING ERRCODE='22023';
    END IF;
    IF NEW.is_4k AND NOT EXISTS (
        SELECT FROM public.face_request_targets f WHERE f.kind=NEW.kind AND f.is_4k
          AND f.revision=target.revision
          AND CASE WHEN NEW.episode_number IS NULL THEN f.whole ELSE f.episode END
    ) THEN
        RAISE EXCEPTION 'This quality is unavailable' USING ERRCODE='22023';
    END IF;
    IF target.library_id IS NOT NULL THEN
        IF NOT EXISTS (SELECT FROM public.defined_libraries d WHERE d.id=target.library_id
           AND d.revision=target.library_revision AND NOT d.archived
           AND d.definition->>'kind'=NEW.kind AND d.definition->'choices'->>'mode'='native') THEN
            RAISE EXCEPTION 'Request destination changed' USING ERRCODE='22023';
        END IF;
        -- Session intake already holds the viewer lock. A double click must not
        -- allocate another quota charge or new work. Episodes have their own index.
        IF NEW.episode_number IS NULL AND EXISTS (
            SELECT FROM public.request_intents i LEFT JOIN public.native_requests n ON n.intent_id=i.id
            WHERE i.plex_account_id=NEW.plex_account_id AND i.viewer_generation=NEW.viewer_generation
              AND i.kind=NEW.kind AND i.tmdb_id=NEW.tmdb_id AND i.is_4k=NEW.is_4k
              AND i.target_revision=target.revision AND i.episode_number IS NULL
              AND i.seasons @> NEW.seasons AND i.seasons <@ NEW.seasons
              AND i.state IN ('new','shadow') AND NOT i.owner_declined
              AND (i.outcome->'gate'->>'result') IS DISTINCT FROM 'decline'
              AND (n.state IS NULL OR n.state NOT IN ('declined','available'))
        ) THEN RETURN NULL; END IF;
        NEW.target_revision := target.revision;
        NEW.target_library := target.library_id;
        NEW.target_library_revision := target.library_revision;
        NEW.target_profile_hash := target.profile_hash;
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION public.bind_request_target() FROM PUBLIC;
-- Same timing and alphabetical order: after from_session and before reconfirm_episode.
CREATE TRIGGER request_intents_pin_target BEFORE INSERT ON public.request_intents
    FOR EACH ROW EXECUTE FUNCTION public.bind_request_target();

-- The portal sees only the signed-in viewer's choices. The worker evaluates the
-- policy again from the immutable snapshot, including reservations and quotas.
CREATE VIEW public.face_request_targets WITH (security_barrier) AS
WITH choices AS (
    SELECT r.kind,r.is_4k,r.revision,v.policy->'defaults' AS defaults,
           g.rules AS inherited,u.rules AS personal
    FROM public.request_targets r
    JOIN public.defined_libraries d ON d.id=r.library_id AND d.revision=r.library_revision
    CROSS JOIN public.face_session s
    CROSS JOIN public.request_approval_current a
    JOIN public.request_approval_versions v ON v.revision=a.revision
    LEFT JOIN LATERAL (SELECT x->'rules' rules,x->>'groupId' grp
                       FROM jsonb_array_elements(v.policy->'viewers') x
                       WHERE x->>'plexAccountId'=s.plex_account_id::text) u ON true
    LEFT JOIN LATERAL (SELECT x->'rules' rules FROM jsonb_array_elements(v.policy->'groups') x
                       WHERE x->>'id'=u.grp) g ON true
    WHERE NOT d.archived AND d.definition->>'kind'=r.kind
      AND d.definition->'choices'->>'mode'='native' AND s.seerr_user_id IS NULL AND v.enabled
), modes AS (
    SELECT *,CASE WHEN kind='movie' THEN 'movies4k' ELSE 'seasons4k' END AS action FROM choices
)
SELECT kind,is_4k,revision,
       NOT is_4k OR coalesce(personal->>action,inherited->>action,defaults->>action,'deny')
           IN ('review','automatic') AS whole,
       kind='show' AND (NOT is_4k OR coalesce(personal->>'episodes4k',inherited->>'episodes4k',
           defaults->>'episodes4k','deny') IN ('review','automatic')) AS episode
FROM modes;
REVOKE ALL ON TABLE face_request_targets FROM PUBLIC;

-- Width is the same evidence the scoring engine uses for cropped frames.
-- Ignore missing or malformed dimensions. A catalog row alone never proves playback.
CREATE VIEW public.request_plex_parts AS
SELECT p.id AS library,t.kind,t.tmdb_id,c.season_number,c.episode_numbers,
       c.arr_edition,ts.edition,ts.seen_at,
       CASE WHEN c.media_info->>'resolution' ~ '^[1-9][0-9]{1,4}x[1-9][0-9]{1,4}$'
            THEN split_part(c.media_info->>'resolution','x',1)::integer >= 3200 END AS is_4k
FROM copies c JOIN defined_plex_sections p ON p.library=c.library_id AND p.source=c.engine
JOIN titles t ON t.id=c.title_id
JOIN title_server ts ON ts.server=c.engine AND ts.library_id=c.library_id
  AND ts.title_id=c.title_id AND ts.rating_key=c.engine_title_id::text
WHERE t.tmdb_id IS NOT NULL AND CASE WHEN t.kind='movie'
  THEN c.engine_file_id=ANY(ts.readable_movie_parts) ELSE c.engine_file_id=ANY(ts.readable_episode_parts) END;
REVOKE ALL ON TABLE request_plex_parts FROM PUBLIC;

CREATE VIEW public.face_target_parts WITH (security_barrier) AS
SELECT DISTINCT p.kind,p.tmdb_id,p.is_4k,p.season_number,e.episode_number
FROM public.face_request_targets f JOIN public.request_targets r USING(kind,is_4k,revision)
JOIN public.request_plex_parts p ON p.library=r.library_id AND p.kind=r.kind AND p.is_4k=r.is_4k
LEFT JOIN LATERAL unnest(p.episode_numbers) AS e(episode_number) ON true
WHERE f.whole OR f.episode
UNION
-- A 4K-only destination must not consume the HD option on the same title.
SELECT p.kind,p.tmdb_id,false,p.season_number,e.episode_number
FROM public.request_plex_parts p
LEFT JOIN LATERAL unnest(p.episode_numbers) AS e(episode_number) ON true
WHERE NOT p.is_4k
  AND EXISTS (SELECT FROM public.face_request_targets f WHERE f.kind=p.kind AND f.is_4k)
  AND NOT EXISTS (SELECT FROM public.request_targets r WHERE r.kind=p.kind AND NOT r.is_4k AND r.library_id IS NOT NULL);
REVOKE ALL ON TABLE face_target_parts FROM PUBLIC;

DROP INDEX request_intents_active_episode;
CREATE UNIQUE INDEX request_intents_active_episode ON request_intents
    (plex_account_id, tmdb_id, is_4k, seasons, episode_number, coalesce(target_revision,0))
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
        WHERE plex_account_id=NEW.plex_account_id AND kind='show' AND is_4k=NEW.is_4k
          AND coalesce(target_revision,0)=coalesce(NEW.target_revision,0)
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

CREATE OR REPLACE VIEW native_request_states AS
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
   OR (i.seerr_user_id IS NULL
       AND NOT EXISTS (SELECT FROM episode_fulfillments e WHERE e.intent_id = i.id)
       AND EXISTS (SELECT FROM defined_libraries d WHERE NOT d.archived
                   AND d.definition ->> 'kind' = i.kind
                   AND d.definition -> 'choices' ->> 'mode' = 'native'));

-- The portal may read the viewer's status, never the private delivery
-- evidence. Keep the same columns, privileges and security barrier.
CREATE OR REPLACE VIEW public.face_my_requests WITH (security_barrier) AS
WITH viewer AS (
    SELECT s.plex_account_id, s.site, s.seerr_user_id, a.generation,
           (SELECT count(*) FROM public.seerr_users u
             WHERE u.site=s.site AND u.plex_id=s.plex_account_id) = 1 AS unique_account
    FROM public.face_session s JOIN public.request_viewer_access a USING (plex_account_id)
), site_rows AS (
    SELECT r.* FROM public.requests r JOIN viewer v ON r.site=v.site
        AND r.requested_by_id=v.seerr_user_id AND v.unique_account
    -- A send can reach the sync before the worker has checked the
    -- acknowledgment. Suppress that row without confirming the send.
    -- A known number also stays private across a viewer reassignment.
    WHERE NOT EXISTS (
        SELECT FROM public.request_intents old
        LEFT JOIN public.acts a ON a.idempotency_key='connected:' || old.id::text
            AND old.outcome #>> '{_delivery,act}'=a.id::text
            AND a.action='request' AND a.actor='requests:connected'
        WHERE old.site=r.site AND old.seerr_user_id=r.requested_by_id AND (
            (old.outcome #>> '{connected,state}'='confirmed'
             AND old.outcome #>> '{connected,receipt,number}'=r.seerr_id::text
             AND (old.plex_account_id<>v.plex_account_id
                  OR old.viewer_generation IS DISTINCT FROM v.generation))
            OR ((a.state IN ('sending','sent','unknown')
                 OR old.outcome #>> '{connected,state}' IN ('sent','unknown'))
                AND CASE WHEN a.result ->> 'number' IS NOT NULL
                         THEN a.result ->> 'number'=r.seerr_id::text
                              AND (old.plex_account_id<>v.plex_account_id
                                   OR old.viewer_generation IS DISTINCT FROM v.generation
                                   OR (old.kind=r.kind AND old.tmdb_id=r.tmdb_id AND old.is_4k=r.is_4k
                                       AND cardinality(old.seasons)=cardinality(r.seasons)
                                       AND old.seasons @> r.seasons AND r.seasons @> old.seasons))
                         ELSE old.kind=r.kind AND old.tmdb_id=r.tmdb_id AND old.is_4k=r.is_4k
                              AND (
                                  -- The same viewer keeps separate later requests,
                                  -- even if some seasons overlap the interrupted send.
                                  (r.requested_at BETWEEN a.sent_at AND a.sent_at + interval '5 minutes'
                                   AND cardinality(old.seasons)=cardinality(r.seasons)
                                   AND old.seasons @> r.seasons AND r.seasons @> old.seasons)
                                  OR ((old.plex_account_id<>v.plex_account_id
                                       OR old.viewer_generation IS DISTINCT FROM v.generation)
                                      AND (old.kind='movie' OR cardinality(r.seasons)=0
                                           OR old.seasons && r.seasons))
                              )
                              AND to_jsonb(r.seerr_id)>coalesce(
                                  old.outcome #> '{_delivery,before,newest,0}','0'::jsonb)
                    END)
        )
    )
), connected AS (
    SELECT i.id, i.seasons, i.outcome #>> '{connected,state}' AS state,
           i.outcome #> '{connected,receipt}' AS receipt,
           r.id AS synced_id, r.status AS synced_status,
           (r.id IS NULL OR (r.request_status IN ('approved','completed')
                AND i.outcome #>> '{connected,receipt,status}' IN ('2','5'))
                OR r.request_status = CASE i.outcome #>> '{connected,receipt,status}'
                WHEN '1' THEN 'pending' WHEN '2' THEN 'approved' WHEN '3' THEN 'declined'
                WHEN '4' THEN 'failed' WHEN '5' THEN 'completed' END)
             AND EXISTS (SELECT FROM unnest(i.seasons) n
                WHERE (i.outcome #> '{connected,receipt,seasons}' ->> n::text)
                    IS DISTINCT FROM (i.outcome #>> '{connected,receipt,status}')) AS split
    FROM public.request_intents i JOIN viewer v ON i.plex_account_id=v.plex_account_id
        AND i.site=v.site AND i.seerr_user_id=v.seerr_user_id
        AND i.viewer_generation=v.generation AND v.unique_account
    LEFT JOIN site_rows r ON i.outcome #>> '{connected,state}'='confirmed'
        AND i.outcome #>> '{connected,receipt,number}'=r.seerr_id::text
        AND i.kind=r.kind AND i.tmdb_id=r.tmdb_id AND i.is_4k=r.is_4k
        AND cardinality(i.seasons)=cardinality(r.seasons)
        AND i.seasons @> r.seasons AND r.seasons @> i.seasons
    WHERE i.outcome ? 'connected' AND NOT i.is_4k AND i.episode_number IS NULL
)
SELECT 'intent'::text AS source, i.id, i.kind, i.tmdb_id, COALESCE(m.seasons, i.seasons) AS seasons,
       i.title, i.year, i.created_at AS asked_at,
       COALESCE(m.status,
           CASE WHEN c.state='confirmed' AND c.split
                     AND c.synced_status IN ('processing','available','removed')
                    THEN 'connected_' || c.synced_status
                WHEN c.state='confirmed' AND c.split THEN 'connected_split'
                WHEN c.synced_id IS NOT NULL THEN 'connected_' || c.synced_status
                WHEN c.state='confirmed' THEN 'connected_' || CASE c.receipt ->> 'status'
                    WHEN '1' THEN 'pending' WHEN '2' THEN 'approved' WHEN '3' THEN 'declined'
                    WHEN '4' THEN 'failed' WHEN '5' THEN 'completed' ELSE 'checking' END
                WHEN c.state='pending' THEN 'connected_queued'
                WHEN c.state IN ('sent','unknown') THEN 'connected_checking'
                WHEN c.state IN ('failed','cancelled') THEN 'connected_not_sent'
                WHEN f.state='declined' THEN 'requested'
                ELSE COALESCE(f.state, i.state) END) AS status,
       CASE WHEN f.version > 0 THEN NULL ELSE i.outcome -> 'gate' ->> 'result' END AS gate,
       CASE WHEN m.status='declined' THEN m.reason
            WHEN f.version > 0 THEN NULL
            WHEN c.state='confirmed' AND c.split THEN (
                SELECT string_agg('Season ' || n::text || ' ' ||
                    CASE c.receipt -> 'seasons' ->> n::text
                        WHEN '1' THEN 'requested' WHEN '2' THEN 'approved' WHEN '3' THEN 'declined'
                        WHEN '4' THEN 'failed' WHEN '5' THEN 'completed' ELSE 'checking' END,
                    ' / ' ORDER BY n)
                FROM unnest(c.seasons) n)
            WHEN c.id IS NOT NULL THEN NULL
            ELSE i.outcome -> 'gate' ->> 'reason' END AS gate_reason,
       NULL::text AS poster_path, i.is_4k AS is_4k, i.episode_number,
       i.episode_number IS NOT NULL AND i.episode_tmdb_id IS NULL AND i.episode_tvdb_id IS NULL
           AND (m.id IS NULL OR m.status = 'requested') AS needs_identity,
       m.id IS NOT NULL AS native
FROM public.request_intents i JOIN viewer v ON v.plex_account_id=i.plex_account_id
LEFT JOIN public.episode_fulfillment_facts f ON f.id=i.id
LEFT JOIN public.native_request_states m ON m.id=i.id
LEFT JOIN connected c ON c.id=i.id
UNION ALL
SELECT 'seerr'::text, r.id, r.kind, r.tmdb_id, r.seasons, m.title, m.year, r.requested_at, r.status,
       NULL, NULL, m.poster_path, r.is_4k, NULL::integer, false, false
FROM site_rows r
LEFT JOIN public.request_media m ON m.kind=r.kind AND m.tmdb_id=r.tmdb_id
WHERE NOT EXISTS (SELECT FROM connected c WHERE c.synced_id=r.id);

CREATE OR REPLACE VIEW public.request_automatic_intents AS
SELECT i.id FROM public.request_intents i
CROSS JOIN public.request_approval_current c
JOIN public.request_approval_versions v ON v.revision=i.approval_revision
JOIN public.request_portal_policy p ON p.revision=i.portal_revision
JOIN public.request_viewer_access a ON a.plex_account_id=i.plex_account_id
LEFT JOIN public.request_viewer_grants g ON g.plex_account_id=i.plex_account_id
WHERE i.seerr_user_id IS NULL AND a.seerr_user_id IS NULL
  AND (coalesce(i.target_revision,0)=0 OR EXISTS (
        SELECT FROM public.request_targets t JOIN public.defined_libraries d ON d.id=t.library_id
        WHERE t.kind=i.kind AND t.is_4k=i.is_4k AND t.revision=i.target_revision
          AND t.library_id=i.target_library AND t.library_revision=i.target_library_revision
          AND d.revision=t.library_revision AND NOT d.archived AND t.profile_hash=i.target_profile_hash))
  AND a.allowed AND a.generation=i.viewer_generation AND i.state='shadow'
  AND i.outcome->>'auto_approve'='true'
  AND ((v.enabled AND c.revision=i.approval_revision AND i.outcome->'policy'->>'verdict'='automatic')
       OR (NOT v.enabled AND g.allowed AND g.auto_approve AND g.generation=i.viewer_generation
           AND NOT EXISTS (SELECT FROM public.request_approval_versions later
                           WHERE later.enabled AND later.revision > v.revision)));

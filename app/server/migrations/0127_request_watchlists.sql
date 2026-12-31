-- Opt-in on both sides, scoped to one verified Plex admission. No Plex
-- credentials, watchlist titles or requester URLs are kept here.
-- A new claim requires recent positive evidence from the exact linked section.
-- The server pass invalidates it on a failed, incomplete or empty read.
CREATE TABLE public.request_inventory_checks (
    server text NOT NULL,
    library_id text PRIMARY KEY,
    library_revision bigint NOT NULL,
    observed_at timestamptz NOT NULL
);
REVOKE ALL ON TABLE public.request_inventory_checks FROM PUBLIC;

CREATE TABLE public.request_watchlists (
    plex_account_id bigint PRIMARY KEY,
    generation bigint NOT NULL,
    portal_revision bigint NOT NULL,
    revision bigint NOT NULL DEFAULT 1,
    movies boolean NOT NULL,
    shows boolean NOT NULL,
    follow_movies boolean NOT NULL DEFAULT false,
    follow_shows boolean NOT NULL DEFAULT false,
    baseline boolean NOT NULL DEFAULT false,
    scan_offset integer NOT NULL DEFAULT 0,
    seen text[] NOT NULL DEFAULT '{}',
    checked_at timestamptz,
    last_result text,
    CHECK (NOT follow_movies OR movies),
    CHECK (NOT follow_shows OR shows),
    CHECK (cardinality(seen)<=2000)
);
REVOKE ALL ON TABLE public.request_watchlists FROM PUBLIC;

CREATE VIEW public.face_watchlist WITH (security_barrier) AS
SELECT w.revision,w.movies,w.shows,w.follow_movies,w.follow_shows,w.baseline,w.seen,w.scan_offset,
       w.checked_at,w.last_result
  FROM public.face_session s
  JOIN public.request_viewer_access a USING(plex_account_id)
  JOIN public.request_watchlists w ON w.plex_account_id=s.plex_account_id AND w.generation=a.generation
  JOIN public.request_portal_policy p ON p.revision=w.portal_revision
 WHERE a.allowed AND a.seerr_user_id IS NULL AND s.seerr_user_id IS NULL AND (w.movies OR w.shows);
REVOKE ALL ON TABLE public.face_watchlist FROM PUBLIC;

-- Only this trigger changes a viewer's choices. Never persist the submitted
-- command. Both the viewer and a concurrent owner revoke share the same lock.
CREATE TABLE public.request_watchlist_choices (
    id bigserial PRIMARY KEY,
    revision bigint NOT NULL,
    command text NOT NULL,
    items text[] NOT NULL
);
REVOKE ALL ON TABLE public.request_watchlist_choices FROM PUBLIC;
CREATE FUNCTION public.accept_watchlist_choice() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp
    SET lock_timeout = '3s' AS $$
DECLARE
    account bigint;
    prefs record;
BEGIN
    PERFORM revision FROM public.request_portal_policy FOR SHARE;
    SELECT plex_account_id INTO account FROM public.face_session;
    IF account IS NULL THEN RAISE EXCEPTION 'Session expired' USING ERRCODE='28000'; END IF;
    IF NEW.command='claim' THEN
        PERFORM revision FROM public.request_approval_current FOR SHARE;
    END IF;
    PERFORM public.lock_request_viewer(account);
    SELECT * INTO prefs FROM public.face_watchlist w WHERE w.revision=NEW.revision;
    IF NOT FOUND OR NEW.items IS NULL OR cardinality(NEW.items)>500 OR
         array_ndims(NEW.items)>1 OR EXISTS (SELECT FROM unnest(NEW.items) k WHERE k IS NULL)
    THEN RAISE EXCEPTION 'Watchlist permission changed' USING ERRCODE='28000'; END IF;
    IF NEW.command='choose' AND NEW.items <@ ARRAY['movie','show']
       AND (prefs.movies OR NOT ('movie'=ANY(NEW.items))) AND (prefs.shows OR NOT ('show'=ANY(NEW.items))) THEN
        UPDATE public.request_watchlists SET follow_movies='movie'=ANY(NEW.items),
           follow_shows='show'=ANY(NEW.items),revision=revision+1,
           baseline=false,scan_offset=0,seen='{}',checked_at=NULL,last_result=NULL
          WHERE plex_account_id=account;
        RETURN NULL;
    END IF;
    IF (NOT prefs.follow_movies AND NOT prefs.follow_shows)
       OR EXISTS (SELECT FROM unnest(NEW.items) k WHERE k !~ '^(movie|show):[a-zA-Z0-9_-]{1,64}$'
                  OR (k LIKE 'movie:%' AND NOT prefs.follow_movies)
                  OR (k LIKE 'show:%' AND NOT prefs.follow_shows)) THEN
        RAISE EXCEPTION 'Invalid watchlist items' USING ERRCODE='28000';
    END IF;
    IF NEW.command='baseline' AND NOT prefs.baseline THEN
        UPDATE public.request_watchlists SET baseline=true,seen=NEW.items,
            checked_at=clock_timestamp(),last_result='baseline'
         WHERE plex_account_id=account;
    ELSIF NEW.command='claim' AND prefs.baseline AND cardinality(NEW.items)=1
        AND NOT prefs.seen && NEW.items AND cardinality(prefs.seen)<2000 THEN
        -- Require a current, explicitly selected HD destination even though
        -- an interactive viewer may also choose a default.
        PERFORM revision FROM public.request_targets WHERE kind=split_part(NEW.items[1],':',1)
            AND NOT is_4k FOR SHARE;
        PERFORM c.library_id FROM public.request_inventory_checks c
            JOIN public.request_targets t ON t.library_id=c.library_id AND t.library_revision=c.library_revision
            JOIN public.defined_plex_sections p ON p.id=c.library_id AND p.source=c.server
            WHERE t.kind=split_part(NEW.items[1],':',1) AND NOT t.is_4k
              AND c.observed_at BETWEEN clock_timestamp()-interval '2 hours' AND clock_timestamp()
            FOR SHARE OF c;
        IF NOT FOUND OR NOT EXISTS (SELECT FROM public.face_request_targets
            WHERE kind=split_part(NEW.items[1],':',1) AND NOT is_4k AND whole) THEN
            RAISE EXCEPTION 'Watchlist target changed' USING ERRCODE='28000';
        END IF;
        UPDATE public.request_watchlists SET seen=seen||NEW.items WHERE plex_account_id=account;
    ELSIF NEW.command IN ('checked','paused','incomplete') AND cardinality(NEW.items)=0 THEN
        UPDATE public.request_watchlists SET checked_at=clock_timestamp(),last_result=NEW.command,
            scan_offset=CASE WHEN NEW.command='checked' THEN 0 ELSE (scan_offset+1)%10000 END
         WHERE plex_account_id=account;
    ELSE
        RAISE EXCEPTION 'Watchlist already processed' USING ERRCODE='28000';
    END IF;
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION public.accept_watchlist_choice() FROM PUBLIC;
CREATE TRIGGER watchlist_from_session BEFORE INSERT ON public.request_watchlist_choices
    FOR EACH ROW EXECUTE FUNCTION public.accept_watchlist_choice();

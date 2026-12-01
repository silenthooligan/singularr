-- The projector writes the same named fields as MOVIE_COLUMNS. A NULL binary key puts an
-- empty normalized display title last. The catalog's provider sort and ID break display ties.
CREATE COLLATION movie_browse_text (provider = icu, locale = 'en-u-kn-true-ks-level1', deterministic = false);
CREATE TABLE movie_browse_titles (
    title_id bigint PRIMARY KEY,
    item jsonb NOT NULL CHECK (jsonb_typeof(item) = 'object'),
    facets jsonb NOT NULL CHECK (jsonb_typeof(facets) = 'object'),
    search_text text NOT NULL,
    sort_key bytea,
    sort_title text NOT NULL DEFAULT '',
    updated_at timestamptz NOT NULL DEFAULT now()
);
-- Bound btree entries even when both the source title and its ICU key are unusually long.
-- ORDER BY uses this prefix, then the complete key and original ties via incremental sort.
CREATE INDEX movie_browse_title_asc ON movie_browse_titles ((substring(sort_key FROM 1 FOR 256)) ASC NULLS LAST);
CREATE INDEX movie_browse_title_desc ON movie_browse_titles ((substring(sort_key FROM 1 FOR 256)) DESC NULLS LAST);
CREATE INDEX movie_browse_size ON movie_browse_titles (((item->>'size')::bigint) DESC NULLS LAST);
CREATE INDEX movie_browse_added ON movie_browse_titles ((rtrim(item->>'added','Z') COLLATE "C") DESC NULLS LAST);
CREATE INDEX movie_browse_runtime ON movie_browse_titles (((item->>'runtime')::bigint) DESC NULLS LAST);
CREATE INDEX movie_browse_plays ON movie_browse_titles (((item->>'plays')::bigint) DESC NULLS LAST);
CREATE INDEX movie_browse_facets ON movie_browse_titles USING gin (facets jsonb_path_ops);
DO $$ BEGIN
    IF EXISTS (SELECT 1 FROM pg_extension WHERE extname = 'pg_trgm') THEN
        EXECUTE 'CREATE INDEX movie_browse_search ON movie_browse_titles USING gin (search_text gin_trgm_ops)';
    END IF;
END $$;

-- No foreign keys to titles: a deleted title must survive here as a tombstone. The worker
-- acknowledges only the revision it actually read, in the transaction publishing its result.
CREATE SEQUENCE movie_browse_revision_seq AS bigint;
CREATE TABLE movie_browse_dirty (
    title_id bigint PRIMARY KEY,
    revision bigint NOT NULL DEFAULT nextval('movie_browse_revision_seq'),
    queued_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX movie_browse_dirty_order ON movie_browse_dirty (queued_at, title_id);
CREATE TABLE movie_browse_source_dirty (
    source text NOT NULL CHECK (source IN ('tmdb', 'library', 'engine', 'title_rating', 'plex_clock')),
    key text NOT NULL,
    revision bigint NOT NULL DEFAULT nextval('movie_browse_revision_seq'),
    queued_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (source, key)
);
CREATE INDEX movie_browse_source_order ON movie_browse_source_dirty (queued_at, source, key);
CREATE TABLE movie_browse_state (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    bootstrap_cursor bigint NOT NULL DEFAULT 0,
    bootstrap_complete boolean NOT NULL DEFAULT false,
    ready boolean NOT NULL DEFAULT false,
    generation bigint NOT NULL DEFAULT 0,
    policy_hash text NOT NULL DEFAULT '',
    updated_at timestamptz NOT NULL DEFAULT now()
);
INSERT INTO movie_browse_state DEFAULT VALUES;
CREATE INDEX title_server_browse_library ON title_server (library_id, title_id);
CREATE INDEX titles_movie_browse_cursor ON titles (id) WHERE kind = 'movie';
CREATE INDEX downloads_movie_browse_title ON downloads (title_id) WHERE absent_since IS NULL AND title_id IS NOT NULL;

CREATE FUNCTION movie_browse_enqueue(ids bigint[]) RETURNS void LANGUAGE sql AS $$
    INSERT INTO movie_browse_dirty(title_id)
    SELECT DISTINCT id FROM unnest(ids) AS v(id) WHERE id IS NOT NULL ORDER BY id
    ON CONFLICT (title_id) DO UPDATE SET revision = EXCLUDED.revision,
        queued_at = LEAST(movie_browse_dirty.queued_at, now())
$$;
CREATE FUNCTION movie_browse_enqueue_sources(origin text, keys text[]) RETURNS void LANGUAGE sql AS $$
    INSERT INTO movie_browse_source_dirty(source, key)
    SELECT DISTINCT origin, k FROM unnest(keys) AS v(k) WHERE k IS NOT NULL ORDER BY 1, 2
    ON CONFLICT (source, key) DO UPDATE SET revision = EXCLUDED.revision
$$;

-- A Plex inventory advances seen_at on every poll. Displayed readings omit timestamps, but
-- the newest observation can win a same-priority tie in face_rating_sources. With one Plex
-- item only the legacy IMDb/TMDB slots can also tie with a manager reading (priority 2).
CREATE FUNCTION movie_browse_plex_competes(provider_id bigint) RETURNS boolean LANGUAGE sql STABLE AS $$
    WITH plex AS MATERIALIZED (
        SELECT s.critic_image,s.audience_image FROM titles t JOIN title_server s ON s.title_id=t.id
        WHERE t.kind='movie' AND t.tmdb_id=provider_id AND s.server_kind='plex'
          AND (s.rating_sources<>'[]'::jsonb OR s.critic_rating IS NOT NULL OR s.audience_rating IS NOT NULL)
    )
    SELECT EXISTS (SELECT FROM plex OFFSET 1) OR (
        EXISTS (SELECT FROM plex WHERE critic_image IN ('imdb://image.rating','themoviedb://image.rating')
            OR audience_image IN ('imdb://image.rating','themoviedb://image.rating'))
        AND EXISTS (SELECT FROM titles t JOIN title_engines e ON e.title_id=t.id
            WHERE t.kind='movie' AND t.tmdb_id=provider_id AND e.rating_sources<>'[]'::jsonb)
    )
$$;

-- Expand only committed source changes. A ratings/library transaction can start before the
-- matching catalog row exists and commit after its first projection. Resolving inside the
-- source trigger would permanently miss that change. Concurrent producers can enqueue again.
CREATE FUNCTION movie_browse_expand_sources(batch_size integer) RETURNS bigint LANGUAGE sql AS $$
    WITH batch AS (
        SELECT source, key FROM movie_browse_source_dirty ORDER BY queued_at, source, key
        LIMIT greatest(0, least(batch_size, 1024)) FOR UPDATE SKIP LOCKED
    ), changed AS (
        DELETE FROM movie_browse_source_dirty s USING batch b
        WHERE (s.source,s.key)=(b.source,b.key) RETURNING s.source,s.key
    ), title_keys AS MATERIALIZED (
        -- A connector may write a rating using a snapshot from before the catalog learned
        -- the title's provider ID. Resolve that ID after the connector commits.
        SELECT c.source,t.tmdb_id AS tmdb FROM changed c
        JOIN titles t ON t.id=CASE WHEN c.source IN ('title_rating','plex_clock') THEN c.key::bigint END
        WHERE t.kind='movie' AND t.tmdb_id IS NOT NULL
    ), clock_keys AS MATERIALIZED (
        SELECT DISTINCT tmdb FROM title_keys WHERE source='plex_clock'
    ), provider_keys(tmdb) AS MATERIALIZED (
        SELECT key::bigint FROM changed WHERE source='tmdb'
        UNION SELECT tmdb FROM title_keys WHERE source='title_rating'
        UNION SELECT tmdb FROM clock_keys WHERE movie_browse_plex_competes(tmdb)
    ), affected(id) AS (
        SELECT t.id FROM provider_keys c JOIN titles t ON t.tmdb_id=c.tmdb WHERE t.kind='movie'
        UNION SELECT ts.title_id FROM changed c JOIN title_server ts ON ts.library_id=c.key WHERE c.source='library'
        UNION SELECT te.title_id FROM changed c JOIN title_engines te ON te.library_id=c.key WHERE c.source='library'
        UNION SELECT te.title_id FROM changed c JOIN title_engines te ON te.engine=c.key WHERE c.source='engine'
    ), queued AS (
        INSERT INTO movie_browse_dirty(title_id)
        SELECT t.id FROM affected a JOIN titles t ON t.id=a.id WHERE t.kind='movie' ORDER BY t.id
        ON CONFLICT (title_id) DO UPDATE SET revision=EXCLUDED.revision,
            queued_at=LEAST(movie_browse_dirty.queued_at, now())
    )
    SELECT count(*) FROM changed
$$;

CREATE FUNCTION movie_browse_title_changed() RETURNS trigger LANGUAGE plpgsql
SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE old_id bigint; new_id bigint; old_tmdb text; new_tmdb text;
BEGIN
    IF TG_OP <> 'INSERT' AND OLD.kind='movie' THEN
        old_id := OLD.id; old_tmdb := OLD.tmdb_id::text;
    END IF;
    IF TG_OP <> 'DELETE' AND NEW.kind='movie' THEN
        new_id := NEW.id; new_tmdb := NEW.tmdb_id::text;
    END IF;
    IF old_id IS NOT NULL OR new_id IS NOT NULL THEN
        -- Deletion can cascade through rating-bearing rows. Other catalog identities sharing
        -- this TMDB key must also lose their former readings.
        IF TG_OP='DELETE' OR (TG_OP='UPDATE' AND
            ROW(OLD.id,OLD.kind,OLD.tmdb_id,OLD.imdb_id,OLD.ext_key,OLD.rating,OLD.imdb_rating)
            IS DISTINCT FROM ROW(NEW.id,NEW.kind,NEW.tmdb_id,NEW.imdb_id,NEW.ext_key,NEW.rating,NEW.imdb_rating)) THEN
            PERFORM movie_browse_enqueue_sources('tmdb', ARRAY[old_tmdb,new_tmdb]);
        END IF;
        PERFORM movie_browse_enqueue(ARRAY[old_id,new_id]);
    END IF;
    RETURN NULL;
END $$;

CREATE FUNCTION movie_browse_child_changed() RETURNS trigger LANGUAGE plpgsql
SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE ids bigint[];
BEGIN
    SELECT array_agg(t.id) INTO ids
    FROM titles t WHERE t.kind='movie' AND t.id IN
        (CASE WHEN TG_OP <> 'INSERT' THEN OLD.title_id END, CASE WHEN TG_OP <> 'DELETE' THEN NEW.title_id END);
    IF ids IS NOT NULL THEN
        IF TG_ARGV[0]='plex_clock' THEN
            PERFORM movie_browse_enqueue_sources('plex_clock', ids::text[]);
            RETURN NULL;
        ELSIF TG_NARGS > 0 THEN
            IF TG_OP <> 'UPDATE' THEN
                PERFORM movie_browse_enqueue_sources('title_rating', ids::text[]);
            ELSIF TG_TABLE_NAME='title_engines' THEN
                IF ROW(OLD.title_id,OLD.engine,OLD.rating_sources,OLD.ratings_observed_at)
                    IS DISTINCT FROM ROW(NEW.title_id,NEW.engine,NEW.rating_sources,NEW.ratings_observed_at) THEN
                    PERFORM movie_browse_enqueue_sources('title_rating', ids::text[]);
                END IF;
            ELSIF ROW(OLD.title_id,OLD.server,OLD.rating_key,OLD.server_kind,OLD.rating_sources,
                    OLD.critic_rating,OLD.critic_image,OLD.audience_rating,OLD.audience_image)
                IS DISTINCT FROM ROW(NEW.title_id,NEW.server,NEW.rating_key,NEW.server_kind,NEW.rating_sources,
                    NEW.critic_rating,NEW.critic_image,NEW.audience_rating,NEW.audience_image) THEN
                PERFORM movie_browse_enqueue_sources('title_rating', ids::text[]);
            END IF;
        END IF;
        PERFORM movie_browse_enqueue(ids);
    END IF;
    RETURN NULL;
END $$;

CREATE FUNCTION movie_browse_provider_changed() RETURNS trigger LANGUAGE plpgsql
SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE old_key text; new_key text;
BEGIN
    IF TG_TABLE_NAME='metadata_cache' THEN
        IF TG_OP <> 'INSERT' AND OLD.key LIKE '/movie/%' THEN old_key := OLD.rating_tmdb_id::text; END IF;
        IF TG_OP <> 'DELETE' AND NEW.key LIKE '/movie/%' THEN new_key := NEW.rating_tmdb_id::text; END IF;
    ELSIF TG_TABLE_NAME='requests' THEN
        IF TG_OP <> 'INSERT' AND OLD.kind='movie' AND OLD.status IN ('pending','approved','processing') THEN old_key := OLD.tmdb_id::text; END IF;
        IF TG_OP <> 'DELETE' AND NEW.kind='movie' AND NEW.status IN ('pending','approved','processing') THEN new_key := NEW.tmdb_id::text; END IF;
        IF old_key IS NOT DISTINCT FROM new_key THEN RETURN NULL; END IF;
    ELSIF TG_TABLE_NAME='discover_items' THEN
        IF TG_OP <> 'INSERT' AND OLD.kind='movie' AND OLD.rating BETWEEN 0 AND 10
            AND (OLD.rating_votes>0 OR (OLD.rating_votes IS NULL AND OLD.rating>0)) THEN old_key := OLD.tmdb_id::text; END IF;
        IF TG_OP <> 'DELETE' AND NEW.kind='movie' AND NEW.rating BETWEEN 0 AND 10
            AND (NEW.rating_votes>0 OR (NEW.rating_votes IS NULL AND NEW.rating>0)) THEN new_key := NEW.tmdb_id::text; END IF;
    ELSE
        IF TG_OP <> 'INSERT' AND OLD.kind='movie' THEN old_key := OLD.tmdb_id::text; END IF;
        IF TG_OP <> 'DELETE' AND NEW.kind='movie' THEN new_key := NEW.tmdb_id::text; END IF;
    END IF;
    IF old_key IS NOT NULL OR new_key IS NOT NULL THEN
        PERFORM movie_browse_enqueue_sources('tmdb', ARRAY[old_key,new_key]);
    END IF;
    RETURN NULL;
END $$;

CREATE FUNCTION movie_browse_library_changed() RETURNS trigger LANGUAGE plpgsql
SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    PERFORM movie_browse_enqueue_sources('library', ARRAY[
        CASE WHEN TG_OP <> 'INSERT' THEN OLD.id END, CASE WHEN TG_OP <> 'DELETE' THEN NEW.id END]);
    PERFORM movie_browse_enqueue_sources('engine', ARRAY[
        CASE WHEN TG_OP <> 'INSERT' AND OLD.section_key IS NOT NULL THEN OLD.managed_by END,
        CASE WHEN TG_OP <> 'DELETE' AND NEW.section_key IS NOT NULL THEN NEW.managed_by END]);
    RETURN NULL;
END $$;

-- Updates to unrelated fields, including polling timestamps, do not schedule a rebuild.
-- Each entry lists the input columns actually used by the movie table and rating view.
DO $$
DECLARE spec record; previous text; following text;
BEGIN
    FOR spec IN SELECT * FROM (VALUES
        ('titles','movie_browse_title_changed()','id ext_key kind tmdb_id imdb_id title sort_title year poster_url rating imdb_rating certification runtime_minutes genres studio collection collection_tmdb_id status in_cinemas digital_release'),
        ('title_engines','movie_browse_child_changed(''ratings'')','title_id library_id engine monitored profile added_at rating_sources ratings_observed_at'),
        ('copies','movie_browse_child_changed()','id title_id size_bytes held media_info mq_score lane date_added'),
        ('untracked_files','movie_browse_child_changed()','title_id size_bytes'),
        ('title_editions','movie_browse_child_changed()','title_id key label rank'),
        ('libraries','movie_browse_library_changed()','id name section_key managed_by'),
        ('requests','movie_browse_provider_changed()','kind tmdb_id status'),
        ('discover_items','movie_browse_provider_changed()','list kind tmdb_id rating rating_votes fetched_at'),
        ('request_rating_sets','movie_browse_provider_changed()','connector kind tmdb_id readings observed_at')
    ) AS s(rel,handler,cols) LOOP
        SELECT string_agg(format('OLD.%I',c),',' ORDER BY n), string_agg(format('NEW.%I',c),',' ORDER BY n)
        INTO previous, following FROM unnest(string_to_array(spec.cols,' ')) WITH ORDINALITY AS v(c,n);
        EXECUTE format('CREATE TRIGGER browse_membership AFTER INSERT OR DELETE ON %I FOR EACH ROW EXECUTE FUNCTION %s', spec.rel,spec.handler);
        EXECUTE format('CREATE TRIGGER browse_change AFTER UPDATE ON %I FOR EACH ROW WHEN (ROW(%s) IS DISTINCT FROM ROW(%s)) EXECUTE FUNCTION %s', spec.rel,previous,following,spec.handler);
    END LOOP;
END $$;

CREATE TRIGGER browse_membership AFTER INSERT OR DELETE ON metadata_cache FOR EACH ROW EXECUTE FUNCTION movie_browse_provider_changed();
CREATE TRIGGER browse_change AFTER UPDATE ON metadata_cache FOR EACH ROW WHEN (
    (OLD.rating_tmdb_id IS NOT NULL OR NEW.rating_tmdb_id IS NOT NULL) AND
    ROW(OLD.key,OLD.rating_tmdb_id,OLD.rating_average,OLD.rating_count_text,OLD.fetched_at,OLD.body->>'poster_path')
    IS DISTINCT FROM ROW(NEW.key,NEW.rating_tmdb_id,NEW.rating_average,NEW.rating_count_text,NEW.fetched_at,NEW.body->>'poster_path')
) EXECUTE FUNCTION movie_browse_provider_changed();

CREATE TRIGGER browse_membership AFTER INSERT OR DELETE ON title_server FOR EACH ROW EXECUTE FUNCTION movie_browse_child_changed('ratings');
CREATE TRIGGER browse_change AFTER UPDATE ON title_server FOR EACH ROW WHEN (
    ROW(OLD.server,OLD.rating_key,OLD.title_id,OLD.library_id,OLD.native_holding,OLD.plays,OLD.added_at,
        OLD.server_kind,OLD.critic_rating,OLD.critic_image,OLD.audience_rating,OLD.audience_image,OLD.rating_sources)
    IS DISTINCT FROM ROW(NEW.server,NEW.rating_key,NEW.title_id,NEW.library_id,NEW.native_holding,NEW.plays,NEW.added_at,
        NEW.server_kind,NEW.critic_rating,NEW.critic_image,NEW.audience_rating,NEW.audience_image,NEW.rating_sources)
) EXECUTE FUNCTION movie_browse_child_changed('ratings');
CREATE TRIGGER browse_clock AFTER UPDATE OF seen_at ON title_server FOR EACH ROW WHEN (
    OLD.seen_at IS DISTINCT FROM NEW.seen_at AND NEW.server_kind='plex'
    AND (NEW.rating_sources <> '[]'::jsonb OR NEW.critic_rating IS NOT NULL OR NEW.audience_rating IS NOT NULL)
) EXECUTE FUNCTION movie_browse_child_changed('plex_clock');

-- Transfers update progress frequently; dirty the movie only on a change of browse state.
CREATE FUNCTION movie_browse_motion(d downloads) RETURNS integer LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE WHEN d.absent_since IS NOT NULL THEN 0 WHEN d.stuck THEN 1
        WHEN CASE WHEN d.protocol='usenet' THEN coalesce(d.status NOT IN ('completed','failed'),true) ELSE d.progress<1 END THEN 2
        WHEN d.queue_state IS NOT NULL AND CASE WHEN d.protocol='usenet' THEN coalesce(d.status='completed',false) ELSE d.progress>=1 END THEN 3
        ELSE 0 END
$$;
CREATE TRIGGER browse_membership AFTER INSERT OR DELETE ON downloads FOR EACH ROW EXECUTE FUNCTION movie_browse_child_changed();
CREATE TRIGGER browse_change AFTER UPDATE ON downloads FOR EACH ROW WHEN (
    (OLD.title_id, movie_browse_motion(OLD)) IS DISTINCT FROM (NEW.title_id, movie_browse_motion(NEW))
) EXECUTE FUNCTION movie_browse_child_changed();

-- A policy/source change can affect every cutoffMet value. Restart a bounded keyset scan
-- rather than enqueueing the catalog in the writer's transaction. Keep the last ready index.
CREATE FUNCTION movie_browse_policy_changed() RETURNS trigger LANGUAGE plpgsql
SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF TG_TABLE_NAME='settings' THEN
        IF NOT ((TG_OP <> 'INSERT' AND OLD.scope='instance' AND OLD.key='system.policySource') OR
                (TG_OP <> 'DELETE' AND NEW.scope='instance' AND NEW.key='system.policySource')) THEN RETURN NULL; END IF;
        IF TG_OP='UPDATE' AND (OLD.scope,OLD.key,OLD.value) IS NOT DISTINCT FROM (NEW.scope,NEW.key,NEW.value) THEN RETURN NULL; END IF;
    ELSIF TG_OP <> 'DELETE' THEN
        -- The worker prefixes the hash with the format/ICU version. Recording the identical
        -- active policy (including normal owner startup) must keep the completed index warm.
        IF EXISTS (SELECT 1 FROM movie_browse_state WHERE split_part(policy_hash,':',-1)=NEW.hash) THEN RETURN NULL; END IF;
    END IF;
    UPDATE movie_browse_state SET bootstrap_cursor=0, bootstrap_complete=false, updated_at=now()
    WHERE singleton AND (bootstrap_cursor<>0 OR bootstrap_complete);
    RETURN NULL;
END $$;
CREATE TRIGGER browse_policy AFTER INSERT OR UPDATE OR DELETE ON policy_versions FOR EACH ROW EXECUTE FUNCTION movie_browse_policy_changed();
CREATE TRIGGER browse_policy AFTER INSERT OR UPDATE OR DELETE ON policy_models FOR EACH ROW EXECUTE FUNCTION movie_browse_policy_changed();
CREATE TRIGGER browse_policy AFTER INSERT OR UPDATE OR DELETE ON settings FOR EACH ROW EXECUTE FUNCTION movie_browse_policy_changed();

-- A bulk truncate has no OLD rows. Scan surviving titles after a source reset; a truncated
-- titles table also removes all formerly indexed movies, including absent IDs a scan cannot find.
CREATE FUNCTION movie_browse_truncated() RETURNS trigger LANGUAGE plpgsql
SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE removed bigint := 0;
BEGIN
    PERFORM 1 FROM movie_browse_state WHERE singleton FOR UPDATE;
    IF TG_TABLE_NAME='titles' THEN
        DELETE FROM movie_browse_titles;
        GET DIAGNOSTICS removed = ROW_COUNT;
        DELETE FROM movie_browse_dirty;
    END IF;
    UPDATE movie_browse_state SET bootstrap_cursor=0, bootstrap_complete=false,
        generation=generation+CASE WHEN removed>0 THEN 1 ELSE 0 END, updated_at=now()
    WHERE singleton AND (bootstrap_cursor<>0 OR bootstrap_complete OR removed>0);
    RETURN NULL;
END $$;
DO $$
DECLARE rel text;
BEGIN
    FOREACH rel IN ARRAY ARRAY['titles','title_engines','copies','untracked_files','title_editions','libraries',
        'requests','discover_items','request_rating_sets','metadata_cache','title_server','downloads',
        'settings','policy_versions','policy_models'] LOOP
        EXECUTE format('CREATE TRIGGER browse_truncate AFTER TRUNCATE ON %I FOR EACH STATEMENT EXECUTE FUNCTION movie_browse_truncated()',rel);
    END LOOP;
END $$;

REVOKE ALL ON FUNCTION movie_browse_enqueue(bigint[]), movie_browse_enqueue_sources(text,text[]),
    movie_browse_expand_sources(integer), movie_browse_title_changed(), movie_browse_child_changed(),
    movie_browse_provider_changed(), movie_browse_library_changed(), movie_browse_policy_changed(),
    movie_browse_truncated() FROM PUBLIC;

-- The collector is opt-in. A source's account window covers manual and scheduled reads.
CREATE TABLE release_collectors (
    source_id uuid PRIMARY KEY REFERENCES native_indexers(id) ON DELETE CASCADE,
    mode text NOT NULL CHECK(mode IN ('off','recent','announce')),
    account_key text NOT NULL,
    daily_limit integer NOT NULL CHECK(daily_limit BETWEEN 1 AND 100000),
    manual_reserve integer NOT NULL CHECK(manual_reserve >= 0 AND manual_reserve < daily_limit),
    interval_minutes integer NOT NULL CHECK(interval_minutes BETWEEN 1 AND 1440),
    next_at timestamptz NOT NULL DEFAULT now(),
    last_ok timestamptz,
    rss_due timestamptz NOT NULL DEFAULT now(),
    last_snapshot timestamptz,
    push_cursor bigint NOT NULL DEFAULT 0,
    push_epoch text,
    anchor text,
    pending_head text,
    page_offset integer NOT NULL DEFAULT 0,
    scan_started timestamptz,
    coverage text NOT NULL DEFAULT 'Awaiting first collection',
    gap_at timestamptz,
    revision bigint NOT NULL DEFAULT 1
);
CREATE INDEX release_collectors_due ON release_collectors(next_at) WHERE mode <> 'off';
CREATE TABLE release_query_usage (
    account_key text NOT NULL,
    requested_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX release_query_window ON release_query_usage(account_key, requested_at);
CREATE TABLE release_cooldowns (account_key text PRIMARY KEY, until_at timestamptz NOT NULL);
CREATE TABLE release_observations (
    source_id uuid NOT NULL REFERENCES native_indexers(id) ON DELETE CASCADE,
    item_key text NOT NULL, title_key text NOT NULL,
    tmdb bigint, imdb bigint, tvdb bigint, evidence jsonb NOT NULL,
    first_seen timestamptz NOT NULL DEFAULT now(), last_seen timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY(source_id,item_key)
);
CREATE INDEX release_title_key ON release_observations(title_key);
CREATE INDEX release_tmdb ON release_observations(tmdb) WHERE tmdb IS NOT NULL;
CREATE INDEX release_tvdb ON release_observations(tvdb) WHERE tvdb IS NOT NULL;
CREATE INDEX release_imdb ON release_observations(imdb) WHERE imdb IS NOT NULL;
CREATE INDEX release_last_seen ON release_observations(last_seen);
CREATE TABLE release_changes (
    seq bigserial PRIMARY KEY, source_id uuid NOT NULL REFERENCES native_indexers(id) ON DELETE CASCADE,
    item_key text NOT NULL, evidence jsonb NOT NULL, observed_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX release_changes_time ON release_changes(observed_at);
CREATE FUNCTION reset_release_source() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.endpoint IS DISTINCT FROM OLD.endpoint OR NEW.protocol IS DISTINCT FROM OLD.protocol THEN
        DELETE FROM release_collectors WHERE source_id=NEW.id;
        DELETE FROM release_observations WHERE source_id=NEW.id;
        DELETE FROM release_changes WHERE source_id=NEW.id;
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER release_source_changed AFTER UPDATE ON native_indexers
    FOR EACH ROW EXECUTE FUNCTION reset_release_source();

-- Record the latest desired state per document. Only acknowledged Meili tasks may dequeue it.
CREATE TABLE release_projection (
    doc text PRIMARY KEY, source_id uuid NOT NULL, item_key text NOT NULL,
    generation bigserial NOT NULL
);
CREATE INDEX release_projection_generation ON release_projection(generation);
CREATE TABLE release_projection_check (id boolean PRIMARY KEY DEFAULT true CHECK(id), refreshed timestamptz NOT NULL);
CREATE FUNCTION queue_release_document() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE src uuid; key text;
BEGIN
    IF TG_OP='DELETE' THEN src=OLD.source_id; key=OLD.item_key;
    ELSE src=NEW.source_id; key=NEW.item_key; END IF;
    INSERT INTO release_projection(doc,source_id,item_key) VALUES(src::text||'_'||key,src,key)
      ON CONFLICT(doc) DO UPDATE SET generation=excluded.generation;
    RETURN NULL;
END $$;
CREATE TRIGGER release_document_changed AFTER INSERT OR UPDATE OF evidence OR DELETE ON release_observations
    FOR EACH ROW EXECUTE FUNCTION queue_release_document();

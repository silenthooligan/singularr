-- Native monitoring (GitHub #20, part 1): each Native library's choice for a movie, a whole show,
-- a season or an episode. A choice is kept by the library, the kind, the TMDB id and the scope,
-- never by the catalog's row: it outlives the row being made again and a show's key moving from
-- TMDB to TVDB. A show's choice covers its regular seasons and a season's its episodes, those
-- listed later included; an episode's covers it alone (`catalog/store/monitoring.rs`). Movies and
-- shows only: a library of another type takes no choice.
CREATE TABLE native_monitoring (
    library_id text NOT NULL REFERENCES defined_libraries (id),
    kind       text NOT NULL CHECK (kind IN ('movie', 'show')),
    tmdb_id    bigint NOT NULL CHECK (tmdb_id > 0),
    -- Both empty for a movie or a whole show; the season alone for a season.
    season     integer CHECK (season >= 0),
    episode    integer CHECK (episode > 0),
    monitored  boolean NOT NULL,
    -- Who set it, as the journal names them, and when.
    set_by     text NOT NULL CHECK (set_by <> ''),
    set_at     timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT native_monitoring_scope
        UNIQUE NULLS NOT DISTINCT (library_id, kind, tmdb_id, season, episode),
    CONSTRAINT native_monitoring_movie CHECK (kind = 'show' OR (season IS NULL AND episode IS NULL)),
    CONSTRAINT native_monitoring_episode CHECK (episode IS NULL OR season IS NOT NULL)
);
-- A title's choices in every library, as the lists, the title page and removal read them.
CREATE INDEX native_monitoring_title ON native_monitoring (kind, tmdb_id);

-- A choice is of its library's kind: a show's choice never sits in a movie library, and a music,
-- home video or other video library takes none.
CREATE FUNCTION native_monitoring_kind() RETURNS trigger LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF NOT EXISTS (SELECT FROM defined_libraries d
                   WHERE d.id = NEW.library_id AND d.definition->>'kind' = NEW.kind) THEN
        RAISE EXCEPTION 'library % takes no % choice', NEW.library_id, NEW.kind
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER native_monitoring_kind BEFORE INSERT OR UPDATE OF library_id, kind ON native_monitoring
    FOR EACH ROW EXECUTE FUNCTION native_monitoring_kind();

-- The movie index reads a movie's choices (`library_rows_for`): a change looks at the movies of
-- its TMDB id again, as 0050 attaches the tables keyed by kind and TMDB id.
CREATE TRIGGER browse_membership AFTER INSERT OR DELETE ON native_monitoring
    FOR EACH ROW EXECUTE FUNCTION movie_browse_provider_changed();
CREATE TRIGGER browse_change AFTER UPDATE ON native_monitoring FOR EACH ROW WHEN (
    ROW(OLD.library_id, OLD.kind, OLD.tmdb_id, OLD.monitored)
    IS DISTINCT FROM ROW(NEW.library_id, NEW.kind, NEW.tmdb_id, NEW.monitored)
) EXECUTE FUNCTION movie_browse_provider_changed();
CREATE TRIGGER browse_truncate AFTER TRUNCATE ON native_monitoring
    FOR EACH STATEMENT EXECUTE FUNCTION movie_browse_truncated();

-- A library added, archived, restored or edited (its mode, its section, its name) changes what
-- its choices and its section's movies read: the movies it has a choice for, and those of its
-- section before and after, are looked at again.
CREATE FUNCTION native_monitoring_library_changed() RETURNS trigger LANGUAGE plpgsql
SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE sources jsonb[];
BEGIN
    PERFORM movie_browse_enqueue_sources('tmdb', ARRAY(
        SELECT m.tmdb_id::text FROM native_monitoring m WHERE m.library_id = NEW.id AND m.kind = 'movie'));
    sources := ARRAY[CASE WHEN TG_OP = 'UPDATE' THEN OLD.definition->'plexSource' END,
                     NEW.definition->'plexSource'];
    PERFORM movie_browse_enqueue_sources('library', ARRAY(
        SELECT l.id FROM libraries l JOIN unnest(sources) AS s(src)
          ON l.integration = s.src->>'source' AND l.machine_id = s.src->>'machine'
         AND l.section_key = s.src->>'section' AND l.kind = s.src->>'kind'
        WHERE l.kind = 'movie'));
    RETURN NULL;
END $$;
CREATE TRIGGER native_monitoring_library_added AFTER INSERT ON defined_libraries
    FOR EACH ROW EXECUTE FUNCTION native_monitoring_library_changed();
CREATE TRIGGER native_monitoring_library_changed AFTER UPDATE ON defined_libraries
    FOR EACH ROW WHEN (ROW(OLD.definition, OLD.archived) IS DISTINCT FROM ROW(NEW.definition, NEW.archived))
    EXECUTE FUNCTION native_monitoring_library_changed();

REVOKE ALL ON FUNCTION native_monitoring_kind(), native_monitoring_library_changed() FROM PUBLIC;

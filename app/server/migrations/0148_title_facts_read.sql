-- What Singularr reads and keeps itself of titles no Radarr or Sonarr holds, and of the titles its
-- own libraries monitor: when TMDB was read, when it is read again, the days the calendar shows,
-- and the title's tags.
SET LOCAL lock_timeout = '5s';

CREATE TABLE title_reads (
    title_id bigint PRIMARY KEY REFERENCES titles (id) ON DELETE CASCADE,
    -- The TMDB id read: a corrected title is read again.
    tmdb_id  bigint NOT NULL,
    -- What it was read for: its own facts, its days, or both. A title needed for more is read again.
    facts    boolean NOT NULL,
    days     boolean NOT NULL,
    read_at  timestamptz NOT NULL DEFAULT now(),
    due_at   timestamptz NOT NULL
);

-- A movie's releases and the episodes of a show's current seasons.
CREATE TABLE title_days (
    title_id bigint NOT NULL REFERENCES titles (id) ON DELETE CASCADE,
    what     text NOT NULL CHECK (what IN ('theaters', 'digital', 'physical', 'episode')),
    season   integer NOT NULL DEFAULT 0 CHECK (season >= 0),
    episode  integer NOT NULL DEFAULT 0 CHECK (episode >= 0),
    day      date NOT NULL,
    name     text,
    PRIMARY KEY (title_id, what, season, episode),
    CHECK ((what = 'episode') = (episode > 0))
);
CREATE INDEX title_days_day ON title_days (day);

-- What a media server says of the streams of a file where its listings leave them out (Plex): read
-- once, and again when the file or its item changed.
CREATE TABLE server_file_streams (
    server  text NOT NULL,
    part    bigint NOT NULL,
    size    bigint,
    changed bigint,
    streams jsonb NOT NULL,
    read_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (server, part)
);

-- The episodes of a show no manager holds, in the managers' sense: `have` with a file, of
-- `episodes` that are wanted and out, or held. Wanted is what an active library here monitors: an
-- episode by its own choice, else its season's, else the show's. A show nobody monitors counts what
-- it holds. No row for a show a manager holds, and none for one a media server holds whose files
-- were not all read: which episodes it lacks is not known.
CREATE VIEW own_episodes AS
SELECT t.id AS title_id, n.episodes, n.have
  FROM titles t
 CROSS JOIN LATERAL (
       SELECT sum(greatest(h.held, coalesce(w.wanted, 0)))::int AS episodes, sum(h.held)::int AS have
         FROM seasons s
         LEFT JOIN (SELECT c.season_number AS season, array_agg(DISTINCT e.number) AS numbers
                      FROM copies c CROSS JOIN LATERAL unnest(c.episode_numbers) AS e (number)
                     WHERE c.title_id = t.id GROUP BY 1) f ON f.season = s.season_number
        CROSS JOIN LATERAL (SELECT coalesce(cardinality(f.numbers), 0) AS held) h
         LEFT JOIN LATERAL (
              SELECT max(CASE WHEN l.monitored THEN s.episode_count - l.not_wanted
                              ELSE h.held + l.wanted END) AS wanted
                FROM (SELECT coalesce(bool_or(m.monitored) FILTER (WHERE m.episode IS NULL AND m.season IS NOT NULL),
                                      bool_or(m.monitored) FILTER (WHERE m.season IS NULL), false) AS monitored,
                             count(*) FILTER (WHERE x.apart AND NOT m.monitored) AS not_wanted,
                             count(*) FILTER (WHERE x.apart AND m.monitored) AS wanted
                        FROM native_monitoring m
                        JOIN defined_libraries d ON d.id = m.library_id AND NOT d.archived
                             AND d.definition->>'kind' = m.kind
                             AND d.definition->'choices'->>'mode' = 'native'
                       -- An episode chosen apart from its season, without a file, and out.
                       CROSS JOIN LATERAL (SELECT m.episode IS NOT NULL
                                  AND NOT coalesce(m.episode = ANY (f.numbers), false)
                                  AND NOT EXISTS (SELECT FROM title_days y
                                       WHERE y.title_id = t.id AND y.season = m.season
                                         AND y.episode = m.episode AND y.day >= current_date) AS apart) x
                       WHERE m.kind = 'show' AND m.tmdb_id = t.tmdb_id
                         AND (m.season IS NULL OR m.season = s.season_number)
                       GROUP BY m.library_id) l) w ON true
        WHERE s.title_id = t.id AND s.season_number > 0) n
 WHERE t.kind = 'show' AND n.episodes IS NOT NULL
   AND NOT EXISTS (SELECT FROM title_engines e WHERE e.title_id = t.id)
   AND (n.have > 0
        OR NOT EXISTS (SELECT FROM title_server v WHERE v.title_id = t.id AND v.native_holding))
   AND NOT EXISTS (
       SELECT FROM title_server v
        WHERE v.title_id = t.id AND v.native_holding
          AND v.listed_episodes > (SELECT count(DISTINCT (c.season_number, e.number))
                FROM copies c CROSS JOIN LATERAL unnest(c.episode_numbers) AS e (number)
               WHERE c.title_id = t.id AND c.engine = v.server AND c.library_id = v.library_id));

-- The movie lists name a movie's profile: its own in a library here, else the library's.
CREATE TRIGGER browse_membership AFTER INSERT OR DELETE ON native_title_profiles
    FOR EACH ROW EXECUTE FUNCTION movie_browse_provider_changed();
CREATE TRIGGER browse_change AFTER UPDATE ON native_title_profiles FOR EACH ROW WHEN (
    ROW(OLD.library_id, OLD.kind, OLD.tmdb_id, OLD.profile)
    IS DISTINCT FROM ROW(NEW.library_id, NEW.kind, NEW.tmdb_id, NEW.profile)
) EXECUTE FUNCTION movie_browse_provider_changed();

-- A title's own tags. The rules that protect files go by tags, so those of a manager stay with the
-- title when the manager lets it go or is disconnected.
CREATE TABLE title_tags (
    title_id bigint NOT NULL REFERENCES titles (id) ON DELETE CASCADE,
    tag      text NOT NULL CHECK (tag = lower(btrim(tag)) AND length(tag) BETWEEN 1 AND 100),
    -- Who set it: a person, a key, or the manager it came from.
    set_by   text NOT NULL,
    set_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (title_id, tag)
);

-- Every tag of a title: its managers' and its own.
CREATE FUNCTION public.title_tags_of(bigint) RETURNS text[]
    LANGUAGE sql STABLE PARALLEL SAFE SET search_path = pg_catalog, public, pg_temp AS $$
    SELECT ARRAY(SELECT DISTINCT lower(btrim(x.tag)) AS tag
                   FROM (SELECT unnest(e.tags) AS tag FROM public.title_engines e WHERE e.title_id = $1
                         UNION ALL
                         SELECT g.tag FROM public.title_tags g WHERE g.title_id = $1) x
                  WHERE btrim(x.tag) <> '' ORDER BY 1)
$$;

CREATE FUNCTION public.keep_title_tags() RETURNS trigger
    LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    -- A title that goes itself takes its tags along.
    INSERT INTO public.title_tags (title_id, tag, set_by)
    SELECT DISTINCT t.id, left(lower(btrim(x.tag)), 100), OLD.engine
      FROM public.titles t CROSS JOIN unnest(OLD.tags) AS x (tag)
     WHERE t.id = OLD.title_id AND btrim(x.tag) <> ''
        ON CONFLICT (title_id, tag) DO NOTHING;
    RETURN NULL;
END $$;
CREATE TRIGGER keep_title_tags AFTER DELETE ON title_engines FOR EACH ROW
    WHEN (cardinality(OLD.tags) > 0) EXECUTE FUNCTION public.keep_title_tags();

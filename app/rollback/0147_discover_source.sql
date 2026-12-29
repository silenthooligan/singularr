BEGIN;
LOCK TABLE _sqlx_migrations, discover_items IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=147 AND success AND description='discover source';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>147 OR (version<>147 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0147 must be the last applied migration';
    END IF;
END $$;
CREATE OR REPLACE VIEW face_rating_sources WITH (security_barrier) AS
SELECT DISTINCT ON (kind, tmdb_id, reading->>'source') kind, tmdb_id,
       jsonb_strip_nulls(jsonb_build_object(
         'source',reading->>'source','via',reading->>'via','scale',reading->'scale','score',reading->'score',
         'classification', CASE WHEN
            (reading->>'source'='rtCritics' AND reading->>'classification' IN ('fresh','rotten','certifiedFresh'))
            OR (reading->>'source'='rtAudience' AND reading->>'classification' IN ('upright','spilled'))
            THEN reading->>'classification' END,
         'votes',CASE WHEN jsonb_typeof(reading->'votes')='number' AND reading->>'votes' ~ '^[1-9][0-9]{0,17}$' THEN reading->'votes' END,
         'url',CASE WHEN (
           CASE reading->>'source'
             WHEN 'tmdb' THEN reading->>'url' ~ '^https://www[.]themoviedb[.]org/(movie|tv)/[0-9]{1,18}/?$'
             WHEN 'imdb' THEN reading->>'url' ~ '^https://www[.]imdb[.]com/title/tt[0-9]{1,18}/?$'
             WHEN 'trakt' THEN reading->>'url' ~ '^https://trakt[.]tv/search/tmdb/[0-9]{1,18}[?]id_type=(movie|show)$'
             WHEN 'metacritic' THEN reading->>'url' ~ '^https://www[.]metacritic[.]com/(movie|tv)/[a-zA-Z0-9_-]{1,200}/?$'
             WHEN 'tvdb' THEN reading->>'url' ~ '^https://thetvdb[.]com/dereferrer/series/[0-9]{1,18}/?$'
             ELSE reading->>'url' ~ '^https://www[.]rottentomatoes[.]com/(m|tv)/[a-zA-Z0-9_-]{1,200}/?$'
           END) THEN reading->>'url' END, 'observedAt',observed)) AS reading
FROM (
    SELECT CASE WHEN key LIKE '/movie/%' THEN 'movie' ELSE 'show' END AS kind, rating_tmdb_id AS tmdb_id,
           jsonb_strip_nulls(jsonb_build_object('source','tmdb','score', rating_average,'scale',10,
           'votes', CASE WHEN rating_count_text ~ '^[1-9][0-9]{0,17}$' THEN (rating_count_text)::bigint END,
           'via','tmdb','url','https://www.themoviedb.org' || split_part(key,'?',1))) AS reading,
           fetched_at AS observed, -1 AS priority, key AS tie
    FROM metadata_cache WHERE rating_tmdb_id IS NOT NULL AND jsonb_typeof(rating_average)='number'
        AND rating_average BETWEEN '0'::jsonb AND '10'::jsonb
        AND (rating_count_text ~ '^[1-9][0-9]{0,17}$' OR (rating_count_text IS NULL AND rating_average>'0'::jsonb))
    UNION ALL
    SELECT t.kind, t.tmdb_id, reading, e.ratings_observed_at, 2, e.engine
    FROM titles t JOIN title_engines e ON e.title_id=t.id
    CROSS JOIN LATERAL jsonb_array_elements(e.rating_sources) AS reading
    UNION ALL
    SELECT t.kind, t.tmdb_id, jsonb_build_object('source', p.source, 'score', round((p.score*10)::numeric),
           'scale', 100, 'via', 'plex', 'classification', p.classification), s.seen_at, 1, s.server || '/' || s.rating_key
    FROM title_server s JOIN titles t ON t.id=s.title_id
    CROSS JOIN LATERAL (VALUES
        ('rtCritics', s.critic_rating, CASE s.critic_image
            WHEN 'rottentomatoes://image.rating.ripe' THEN 'fresh'
            WHEN 'rottentomatoes://image.rating.rotten' THEN 'rotten'
            WHEN 'rottentomatoes://image.rating.certified' THEN 'certifiedFresh' END),
        ('rtAudience', s.audience_rating, CASE s.audience_image
            WHEN 'rottentomatoes://image.rating.upright' THEN 'upright'
            WHEN 'rottentomatoes://image.rating.spilled' THEN 'spilled' END)
    ) AS p(source,score,classification)
    WHERE s.server_kind='plex' AND p.classification IS NOT NULL AND p.score BETWEEN 0 AND 10
    UNION ALL
    SELECT t.kind, t.tmdb_id, jsonb_strip_nulls(jsonb_build_object('source',p.source,'score',p.score,
           'scale',10,'via','plex','url',CASE
             WHEN p.source='imdb' AND t.imdb_id ~ '^tt[0-9]{1,18}$' THEN 'https://www.imdb.com/title/' || t.imdb_id
             WHEN p.source='tmdb' THEN 'https://www.themoviedb.org/' || CASE t.kind WHEN 'movie' THEN 'movie/' ELSE 'tv/' END || t.tmdb_id END)),
           s.seen_at, 2, s.server || '/' || s.rating_key
    FROM title_server s JOIN titles t ON t.id=s.title_id
    CROSS JOIN LATERAL (VALUES (s.critic_rating,s.critic_image), (s.audience_rating,s.audience_image)) AS slot(score,image)
    CROSS JOIN LATERAL (SELECT slot.score, CASE slot.image WHEN 'imdb://image.rating' THEN 'imdb'
             WHEN 'themoviedb://image.rating' THEN 'tmdb' END AS source) AS p
    WHERE s.server_kind='plex' AND p.source IS NOT NULL AND p.score BETWEEN 0 AND 10
    UNION ALL
    SELECT t.kind,t.tmdb_id,reading,s.seen_at,1,s.server || '/' || s.rating_key || '/native'
    FROM title_server s JOIN titles t ON t.id=s.title_id
    CROSS JOIN LATERAL jsonb_array_elements(s.rating_sources) AS reading
    WHERE s.server_kind='plex'
    UNION ALL
    SELECT kind, tmdb_id, reading, observed_at, 0, connector
    FROM request_rating_sets CROSS JOIN LATERAL jsonb_array_elements(readings) AS reading
    UNION ALL
    SELECT kind, tmdb_id, jsonb_strip_nulls(jsonb_build_object('source','tmdb','via','seerr',
        'score',rating,'scale',10,'votes',rating_votes,'url','https://www.themoviedb.org/' ||
        CASE kind WHEN 'movie' THEN 'movie/' ELSE 'tv/' END || tmdb_id)), fetched_at, 3, list
    FROM discover_items WHERE rating BETWEEN 0 AND 10 AND
        (rating_votes > 0 OR (rating_votes IS NULL AND rating > 0))
    UNION ALL
    SELECT t.kind, t.tmdb_id, jsonb_build_object('source',r.source,'score',r.score,
           'scale',10,'via','radarr'), NULL, 4, t.ext_key
    FROM titles t CROSS JOIN LATERAL (VALUES ('imdb',t.imdb_rating),('tmdb',t.rating)) AS r(source,score)
    WHERE t.kind='movie' AND r.score > 0 AND r.score <= 10 AND EXISTS
        (SELECT 1 FROM title_engines e WHERE e.title_id=t.id AND e.ratings_observed_at IS NULL)
) AS readings
WHERE tmdb_id IS NOT NULL AND reading->>'via' IN ('tmdb','seerr','plex','radarr','sonarr')
    AND ((reading->>'source' IN ('tmdb','imdb','trakt','tvdb') AND reading->'scale' = '10'::jsonb)
      OR (reading->>'source' IN ('rtCritics','rtAudience','metacritic') AND reading->'scale' = '100'::jsonb))
    AND jsonb_typeof(reading->'score')='number' AND reading->'score' BETWEEN '0'::jsonb AND reading->'scale'
ORDER BY kind, tmdb_id, reading->>'source', priority, observed DESC NULLS LAST, tie;
ALTER TABLE discover_items DROP COLUMN via;
DELETE FROM _sqlx_migrations WHERE version=147;
COMMIT;

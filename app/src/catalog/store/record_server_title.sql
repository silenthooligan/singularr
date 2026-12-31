-- A single unambiguous same-kind match may receive the observation. Different IDs for a
-- provider disagree even when another provider happens to match. Never pick a row by order.
-- $18: the title is the catalog's own (any on the Native path, on the Connected one those of a
-- Native library's section): it is introduced and refreshed, and its row holds it. $22: a Plex row. A Plex row holds its title on any path
-- while no manager links the title, so a change of path never removes one.
-- $23 (TMDB), $24 (TVDB), $25 (IMDb): the valid ids of a provider the server listed with two or
-- more values for this item; that provider's single id ($13, $14 or $15) is then NULL. Any
-- listed id finds a candidate, a candidate with an id for that provider must hold one of them,
-- and such an item only links: it never introduces or refreshes a title, so it cannot change how
-- another item matches.
WITH candidates AS MATERIALIZED (
    SELECT id, tmdb_id, tvdb_id, imdb_id FROM titles
    WHERE kind = $12 AND (tmdb_id = $13 OR tvdb_id = $14 OR imdb_id = $15
        OR tmdb_id = ANY($23::bigint[]) OR tvdb_id = ANY($24::bigint[])
        OR imdb_id = ANY($25::text[]))
), matched AS (
    SELECT id FROM candidates
    WHERE (SELECT count(*) FROM candidates) = 1
      AND (tmdb_id IS NULL OR tmdb_id = ANY($23::bigint[])
           OR (cardinality($23::bigint[]) = 0 AND ($13::bigint IS NULL OR tmdb_id = $13)))
      AND (tvdb_id IS NULL OR tvdb_id = ANY($24::bigint[])
           OR (cardinality($24::bigint[]) = 0 AND ($14::bigint IS NULL OR tvdb_id = $14)))
      AND (imdb_id IS NULL OR imdb_id = ANY($25::text[])
           OR (cardinality($25::text[]) = 0 AND ($15::text IS NULL OR imdb_id = $15)))
), refreshed AS (
    UPDATE titles t SET title=$19, sort_title=$20, year=COALESCE($21,t.year),
        tmdb_id=COALESCE(t.tmdb_id,$13), tvdb_id=COALESCE(t.tvdb_id,$14),
        imdb_id=COALESCE(t.imdb_id,$15), updated_at=now()
    WHERE $18 AND t.id IN (SELECT id FROM matched) AND $19 <> ''
      AND cardinality($23::bigint[]) = 0 AND cardinality($24::bigint[]) = 0
      AND cardinality($25::text[]) = 0
      AND NOT EXISTS (SELECT 1 FROM title_engines te WHERE te.title_id=t.id)
      AND (t.title,t.sort_title,t.year,t.tmdb_id,t.tvdb_id,t.imdb_id) IS DISTINCT FROM
          ($19,$20,COALESCE($21,t.year),COALESCE(t.tmdb_id,$13),
           COALESCE(t.tvdb_id,$14),COALESCE(t.imdb_id,$15))
    RETURNING t.id
), introduced AS (
    INSERT INTO titles(ext_key,kind,tmdb_id,tvdb_id,imdb_id,title,sort_title,year)
    SELECT CASE WHEN $12='show' AND $14::bigint IS NOT NULL THEN 'show:tvdb:' || $14::bigint
                ELSE $12 || ':tmdb:' || $13::bigint END, $12,$13,$14,$15,$19,$20,$21
    WHERE $18 AND $13::bigint IS NOT NULL AND $19 <> '' AND NOT EXISTS (SELECT 1 FROM candidates)
      AND cardinality($23::bigint[]) = 0 AND cardinality($24::bigint[]) = 0
      AND cardinality($25::text[]) = 0
    ON CONFLICT (ext_key) DO NOTHING
    RETURNING id
), resolved AS (
    SELECT id FROM matched UNION ALL SELECT id FROM introduced
), written AS (
INSERT INTO title_server(server,rating_key,title_id,library_id,critic_rating,critic_image,
    audience_rating,audience_image,plays,last_played,edition,added_at,seen_at,server_kind,rating_sources,native_holding)
SELECT $1,$2,id,$3,$4,$5,$6,$7,$8,$9,$10,$11,coalesce($26::timestamptz,clock_timestamp()),$16,$17,
    $18 OR ($22 AND NOT EXISTS (SELECT 1 FROM title_engines te WHERE te.title_id=resolved.id)
            -- Nor while the library this section is linked to holds the title by itself.
            AND NOT EXISTS (SELECT 1 FROM linked_server_sections s
                JOIN title_server o ON o.library_id=s.id AND o.server='singularr' AND o.native_holding
                WHERE s.library=$3 AND o.title_id=resolved.id))
FROM resolved
ON CONFLICT (server,rating_key) DO UPDATE SET
    title_id=EXCLUDED.title_id, library_id=EXCLUDED.library_id, seen_at=EXCLUDED.seen_at,
    critic_rating=EXCLUDED.critic_rating, critic_image=EXCLUDED.critic_image,
    audience_rating=EXCLUDED.audience_rating, audience_image=EXCLUDED.audience_image,
    plays=EXCLUDED.plays, last_played=EXCLUDED.last_played, edition=EXCLUDED.edition,
    added_at=EXCLUDED.added_at, server_kind=EXCLUDED.server_kind,
    rating_sources=EXCLUDED.rating_sources, native_holding=EXCLUDED.native_holding,
    listed_episodes=NULL, readable_movie_parts=NULL, readable_episode_parts=NULL
    RETURNING title_id
)
SELECT title_id, EXISTS (SELECT 1 FROM introduced), EXISTS (SELECT 1 FROM refreshed)
FROM written

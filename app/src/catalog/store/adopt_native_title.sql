-- A manager's title ($1 its key, $2 its kind, $3 to $5 its TMDB, TVDB and IMDb ids) takes the one
-- title a Plex row holds and no manager links when that title alone shares an id with it: under
-- the manager's key and ids, keeping its id and what hangs on it. A Plex observation whose ids
-- the manager contradicts no longer describes the title, so its rows go. When more than one title
-- shares an id, none is taken and none is removed. Adoption never deletes a title.
WITH candidates AS MATERIALIZED (
    SELECT id FROM titles
    WHERE kind=$2 AND (tmdb_id=$3 OR tvdb_id=$4 OR imdb_id=$5)
), contradicted AS (
    SELECT t.id, t.ext_key, EXISTS (SELECT 1 FROM title_engines te WHERE te.title_id=t.id) AS linked
    FROM titles t JOIN candidates c ON c.id=t.id
    WHERE t.tmdb_id<>$3 OR t.tvdb_id<>$4 OR t.imdb_id<>$5
), adopted AS (
    UPDATE titles t SET ext_key=$1, tmdb_id=COALESCE($3::bigint,t.tmdb_id),
        tvdb_id=COALESCE($4::bigint,t.tvdb_id), imdb_id=COALESCE($5::text,t.imdb_id),
        updated_at=now()
    FROM candidates c
    WHERE t.id=c.id
      AND (SELECT count(*) FROM candidates)=1
      AND (t.ext_key=$1 OR NOT EXISTS (SELECT 1 FROM titles owned WHERE owned.ext_key=$1))
      AND NOT EXISTS (SELECT 1 FROM title_engines te WHERE te.title_id=t.id)
      AND EXISTS (SELECT 1 FROM title_server ts WHERE ts.title_id=t.id AND ts.native_holding)
    RETURNING t.id
)
-- The rows of the title adopted, and of a linked title already under the manager's key.
DELETE FROM title_server ts USING contradicted c
WHERE ts.title_id=c.id
  AND (c.id IN (SELECT id FROM adopted) OR (c.ext_key=$1 AND c.linked))

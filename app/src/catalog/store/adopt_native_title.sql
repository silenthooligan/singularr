WITH candidates AS MATERIALIZED (
    SELECT id, tmdb_id, tvdb_id, imdb_id FROM titles
    WHERE kind=$2 AND (tmdb_id=$3 OR tvdb_id=$4 OR imdb_id=$5)
),
-- Do not let an old Plex observation follow a manager's replacement identity.
contradicted AS (
    SELECT c.id FROM candidates c
    WHERE c.tmdb_id<>$3 OR c.tvdb_id<>$4 OR c.imdb_id<>$5
), discarded AS (
    DELETE FROM titles t USING contradicted c
    WHERE t.id=c.id AND (t.ext_key=$1 OR t.tmdb_id=$3)
      AND NOT EXISTS (SELECT 1 FROM title_engines te WHERE te.title_id=t.id)
      AND EXISTS (SELECT 1 FROM title_server ts WHERE ts.title_id=t.id AND ts.native_holding)
), detached AS (
    DELETE FROM title_server ts USING titles t, contradicted c WHERE t.id=ts.title_id
      AND t.id=c.id AND t.ext_key=$1 AND EXISTS (SELECT 1 FROM title_engines te WHERE te.title_id=t.id)
)
UPDATE titles t SET ext_key=$1
FROM candidates c
WHERE t.id=c.id AND t.ext_key<>$1
  AND (SELECT count(*) FROM candidates)=1
  AND (c.tmdb_id IS NULL OR $3::bigint IS NULL OR c.tmdb_id=$3)
  AND (c.tvdb_id IS NULL OR $4::bigint IS NULL OR c.tvdb_id=$4)
  AND (c.imdb_id IS NULL OR $5::text IS NULL OR c.imdb_id=$5)
  AND NOT EXISTS (SELECT 1 FROM titles owned WHERE owned.ext_key=$1)
  AND NOT EXISTS (SELECT 1 FROM title_engines te WHERE te.title_id=t.id)
  AND EXISTS (SELECT 1 FROM title_server ts WHERE ts.title_id=t.id AND ts.native_holding)

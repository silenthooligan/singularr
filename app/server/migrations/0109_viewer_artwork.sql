-- Project only the ThumbHash for a path the portal can already display.
-- An image id, a cached title or a workspace link grants no viewer access.
ALTER TABLE artwork_references ADD COLUMN thumbhash bytea
    CHECK (octet_length(thumbhash) BETWEEN 5 AND 25);

CREATE OR REPLACE VIEW face_discover WITH (security_barrier) AS
SELECT d.list, d.position, d.kind, d.tmdb_id, d.title, d.year, d.overview, d.rating,
       d.poster_path, d.backdrop_path, d.fetched_at,
       encode(p.thumbhash, 'base64') AS poster_hash, encode(b.thumbhash, 'base64') AS backdrop_hash
FROM discover_items d
LEFT JOIN artwork_references p
    ON d.poster_path ~ '^/[a-zA-Z0-9][a-zA-Z0-9_-]{0,194}[.](jpg|jpeg|png|webp)$'
   AND p.source = encode(sha256(convert_to('https://image.tmdb.org/t/p/w500' || d.poster_path, 'UTF8')), 'hex')
LEFT JOIN artwork_references b
    ON d.backdrop_path ~ '^/[a-zA-Z0-9][a-zA-Z0-9_-]{0,194}[.](jpg|jpeg|png|webp)$'
   AND b.source = encode(sha256(convert_to('https://image.tmdb.org/t/p/w1280' || d.backdrop_path, 'UTF8')), 'hex');

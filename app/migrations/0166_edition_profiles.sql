-- An edition of a movie can have a quality profile of its own (#793): the theatrical in 4K, the
-- Extended in 1080p. NULL: the title's profile, else the library's.
SET LOCAL lock_timeout = '5s';

ALTER TABLE native_title_editions ADD COLUMN profile text CHECK (profile <> '');

-- The edition the owner gave a file by hand. It outranks the file's record and the title inside it.
ALTER TABLE file_releases ADD COLUMN edition_set text CHECK (edition_set <> '');

-- The release an encoded file was made from, and the edition that release names (#793): the file's
-- own name lost it.
ALTER TABLE file_releases ADD COLUMN made_from text, ADD COLUMN made_edition text;

-- A movie held in a named edition stays wanted in the editions it is held in. Without a list a lost
-- Director's Cut came back as whatever edition was found first.
INSERT INTO native_title_editions (library_id, tmdb_id, key, label, set_by)
SELECT m.library_id, m.tmdb_id, c.edition_key, min(c.edition_label), 'system:editions'
  FROM native_monitoring m
  JOIN titles t ON t.kind = 'movie' AND t.tmdb_id = m.tmdb_id
  JOIN defined_plex_sections s ON s.id = m.library_id
  JOIN copies c ON c.title_id = t.id AND c.library_id = s.library
 WHERE m.kind = 'movie' AND m.season IS NULL AND c.edition_key <> '' AND c.edition_label <> ''
   AND EXISTS (SELECT FROM copies n WHERE n.title_id = t.id AND n.library_id = s.library
                  AND n.edition_marked AND n.edition_key <> 'theatrical')
   AND NOT EXISTS (SELECT FROM native_title_editions e
                    WHERE e.library_id = m.library_id AND e.tmdb_id = m.tmdb_id)
 GROUP BY m.library_id, m.tmdb_id, c.edition_key;

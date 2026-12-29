-- How each file of a title was released: the name of its release and what the manager that imported
-- it recorded of it. A library's own file name leaves most of that out, so it stays when a manager
-- lets the file go or is disconnected, and when a media server gives the file a new number.
SET LOCAL lock_timeout = '5s';

CREATE TABLE file_releases (
    title_id      bigint NOT NULL REFERENCES titles (id) ON DELETE CASCADE,
    -- The file's name in the library, without its folders: each server and manager sees the
    -- folders by another path.
    file          text NOT NULL,
    scene_name    text,
    original_path text,
    quality       text,
    release_group text,
    -- The manager's edition, else the one read from the file.
    edition       text,
    proper        boolean NOT NULL DEFAULT false,
    repack        boolean NOT NULL DEFAULT false,
    kept_at       timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (title_id, file)
);

CREATE FUNCTION public.keep_file_releases() RETURNS trigger
    LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    -- A title that goes itself takes them along.
    INSERT INTO public.file_releases AS r (title_id, file, scene_name, original_path, quality,
                                           release_group, edition, proper, repack)
    SELECT DISTINCT ON (g.title_id, x.file) g.title_id, x.file, g.scene_name, g.original_path,
           g.arr_quality, g.arr_group,
           coalesce(nullif(btrim(g.arr_edition), ''), CASE WHEN g.edition_marked THEN g.edition_label END),
           g.arr_proper, g.arr_repack
      FROM gone g
     CROSS JOIN LATERAL (SELECT regexp_replace(g.relative_path, '^.*[/\\]', '') AS file) x
     WHERE (g.scene_name <> '' OR g.original_path <> '' OR g.arr_quality <> '' OR g.arr_group <> '')
       AND x.file <> '' AND EXISTS (SELECT FROM public.titles t WHERE t.id = g.title_id)
     ORDER BY g.title_id, x.file, g.arr_quality IS NULL, g.id DESC
        ON CONFLICT (title_id, file) DO UPDATE SET scene_name = EXCLUDED.scene_name,
           original_path = EXCLUDED.original_path, quality = EXCLUDED.quality,
           release_group = EXCLUDED.release_group, edition = EXCLUDED.edition,
           proper = EXCLUDED.proper, repack = EXCLUDED.repack, kept_at = now();
    RETURN NULL;
END $$;
CREATE TRIGGER keep_file_releases AFTER DELETE ON copies REFERENCING OLD TABLE AS gone
    FOR EACH STATEMENT EXECUTE FUNCTION public.keep_file_releases();

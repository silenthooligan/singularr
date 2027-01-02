-- Which file an import in a manager's history brought, and the name that file had in its download.
-- Sonarr scores a file by that name and gives it out in its history alone.
SET LOCAL lock_timeout = '5s';

ALTER TABLE manager_history
    ADD COLUMN file_id     bigint,
    ADD COLUMN source_file text CHECK (source_file <> '');

-- What is kept already is read from the managers once more.
DELETE FROM markers WHERE name = 'history.kept';

-- The languages a manager recorded of a file. Singularr reads the tracks; a file the manager holds to
-- be in the title's original language keeps that beside them. Only a manager's copy has its score.
ALTER TABLE copies ADD COLUMN recorded_languages text[] NOT NULL DEFAULT '{}';
ALTER TABLE file_releases ADD COLUMN languages text[] NOT NULL DEFAULT '{}';
CREATE OR REPLACE FUNCTION public.keep_file_releases() RETURNS trigger
    LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    -- A title that goes itself takes them along.
    INSERT INTO public.file_releases AS r (title_id, file, scene_name, original_path, quality,
                                           release_group, edition, proper, repack, languages)
    SELECT DISTINCT ON (g.title_id, x.file) g.title_id, x.file, g.scene_name, g.original_path,
           g.arr_quality, g.arr_group,
           coalesce(nullif(btrim(g.arr_edition), ''), CASE WHEN g.edition_marked THEN g.edition_label END),
           g.arr_proper, g.arr_repack,
           CASE WHEN g.arr_score IS NULL THEN g.recorded_languages ELSE g.languages END
      FROM gone g
     CROSS JOIN LATERAL (SELECT regexp_replace(g.relative_path, '^.*[/\\]', '') AS file) x
     WHERE (g.scene_name <> '' OR g.original_path <> '' OR g.arr_quality <> '' OR g.arr_group <> '')
       AND x.file <> '' AND EXISTS (SELECT FROM public.titles t WHERE t.id = g.title_id)
     ORDER BY g.title_id, x.file, g.arr_quality IS NULL, g.id DESC
        ON CONFLICT (title_id, file) DO UPDATE SET scene_name = EXCLUDED.scene_name,
           original_path = EXCLUDED.original_path, quality = EXCLUDED.quality,
           release_group = EXCLUDED.release_group, edition = EXCLUDED.edition,
           proper = EXCLUDED.proper, repack = EXCLUDED.repack, languages = EXCLUDED.languages,
           kept_at = now();
    RETURN NULL;
END $$;

-- Stop Singularr before running this script as the migration owner.
BEGIN;
LOCK TABLE _sqlx_migrations, manager_history, copies, file_releases IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 177 AND success AND description = 'history sources';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version > 177 OR (version <> 177 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Migration 0177 must be the last applied migration';
    END IF;
END $$;
ALTER TABLE manager_history DROP COLUMN file_id, DROP COLUMN source_file;
CREATE OR REPLACE FUNCTION public.keep_file_releases() RETURNS trigger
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
ALTER TABLE file_releases DROP COLUMN languages;
ALTER TABLE copies DROP COLUMN recorded_languages;
DELETE FROM _sqlx_migrations WHERE version = 177;
COMMIT;

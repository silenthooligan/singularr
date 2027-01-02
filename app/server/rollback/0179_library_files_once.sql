BEGIN;
LOCK TABLE _sqlx_migrations IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 179 AND success AND description = 'library files once';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version > 179 OR (version <> 179 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Migration 0179 must be the last applied migration';
    END IF;
END $$;
-- The view as 0143 made it.
CREATE OR REPLACE VIEW public.counted_copies AS
SELECT c.id, c.title_id, c.library_id, c.engine, c.size_bytes, c.protections, c.mq_score,
       c.date_added
  FROM public.copies c
 WHERE NOT EXISTS (
        SELECT FROM public.libraries l
          JOIN public.copies o ON o.title_id = c.title_id AND o.engine <> c.engine
                       AND o.size_bytes = c.size_bytes
                       AND o.season_number IS NOT DISTINCT FROM c.season_number
          JOIN public.title_engines te ON te.title_id = o.title_id AND te.engine = o.engine
         WHERE l.id = c.library_id AND l.section_key IS NOT NULL AND l.integration = c.engine);
DELETE FROM _sqlx_migrations WHERE version = 179;
COMMIT;

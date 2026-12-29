BEGIN;
LOCK TABLE _sqlx_migrations, native_search_schedules, native_indexers IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=142 AND success AND description='jackett';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>142 OR (version<>142 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0142 must be the last applied migration';
    END IF;
END $$;
-- A library that asked Jackett asks nothing live. What was collected through a manager goes with
-- its sources: the version before knows no Jackett to read them through.
UPDATE public.native_search_schedules SET live_source = 'none', revision = revision + 1
 WHERE live_source = 'jackett';
DELETE FROM public.native_indexers WHERE connector IS NOT NULL AND connector LIKE 'jackett%';
ALTER TABLE public.native_search_schedules
    DROP CONSTRAINT native_search_schedules_live_source_check;
ALTER TABLE public.native_search_schedules
    ADD CONSTRAINT native_search_schedules_live_source_check
    CHECK (live_source IN ('none', 'direct', 'prowlarr'));
DELETE FROM _sqlx_migrations WHERE version=142;
COMMIT;

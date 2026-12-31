BEGIN;
LOCK TABLE _sqlx_migrations, native_grabs, failed_releases IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=140 AND success AND description='refused downloads';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>140 OR (version<>140 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0140 must be the last applied migration';
    END IF;
END $$;
-- The records stay as failures of their client, their search done.
UPDATE public.failed_releases SET search = 'skipped', client_hold = false, retry_at = NULL
 WHERE refused AND (search = 'due' OR client_hold);
ALTER TABLE public.failed_releases DROP COLUMN refused;
UPDATE public.native_grabs SET removed_why = 'failed' WHERE removed_why = 'refused';
ALTER TABLE public.native_grabs DROP CONSTRAINT native_grabs_removed_why_check;
ALTER TABLE public.native_grabs ADD CONSTRAINT native_grabs_removed_why_check
    CHECK (removed_why IN ('failed', 'stuck', 'finished'));
DELETE FROM _sqlx_migrations WHERE version=140;
COMMIT;

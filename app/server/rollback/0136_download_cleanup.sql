BEGIN;
LOCK TABLE _sqlx_migrations, native_grabs, failed_releases IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=136 AND success AND description='download cleanup';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>136 OR (version<>136 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0136 must be the last applied migration';
    END IF;
END $$;
ALTER TABLE public.failed_releases DROP COLUMN stuck_hours;
ALTER TABLE public.native_grabs
    DROP COLUMN progress_bytes,
    DROP COLUMN idle_seconds,
    DROP COLUMN idle_seen_at,
    DROP COLUMN removed_at,
    DROP COLUMN removed_why;
DELETE FROM _sqlx_migrations WHERE version=136;
COMMIT;

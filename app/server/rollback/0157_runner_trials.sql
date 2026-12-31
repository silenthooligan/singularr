-- Stop Singularr before running this script as the migration owner.
BEGIN;
LOCK TABLE _sqlx_migrations, processing_runs IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=157 AND success AND description='runner trials';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>157 OR (version<>157 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0157 must be the last applied migration';
    END IF;
    -- The version before can neither verify nor compare one.
    IF EXISTS (SELECT FROM processing_runs
               WHERE trial AND (plan->'native') IS DISTINCT FROM 'true'::jsonb) THEN
        RAISE EXCEPTION 'Trials of the step runner remain. Preserve their run folders and use a pre-upgrade backup.';
    END IF;
END $$;
ALTER TABLE processing_runs
    DROP COLUMN files_unwanted_at,
    DROP CONSTRAINT processing_runs_trial,
    ADD CONSTRAINT processing_runs_trial CHECK (
        NOT trial OR (
            controller AND class = 'hand'
            AND (plan->'native') IS NOT DISTINCT FROM 'true'::jsonb
            AND (plan #> '{frame,native}') IS NOT DISTINCT FROM 'true'::jsonb
            AND COALESCE(plan #>> '{output,to}', 'check_only') <> 'check_only'
            AND NOT record_first
            AND state IN ('queued', 'staged', 'waiting', 'working', 'verifying',
                          'checked', 'failed', 'refused', 'cancelled', 'not_needed')
        )
    );
DELETE FROM _sqlx_migrations WHERE version=157;
COMMIT;

-- Stop the services and back up the database before reverting this migration.
BEGIN;
LOCK TABLE _sqlx_migrations, seerr_transfers, seerr_transfer_history, request_approval_versions, request_intents IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 123 AND success AND description = 'seerr migration';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0123 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 123 OR (version <> 123 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0123';
    END IF;
    -- A reversed transfer still owns the history of earlier receipts. An
    -- older worker cannot reconstruct their reservations or approval reasons.
    IF EXISTS (SELECT FROM seerr_transfers) OR EXISTS (
        SELECT FROM request_approval_versions WHERE jsonb_path_exists(policy, '$.**.seasonsPerShow4k')
    ) THEN
        RAISE EXCEPTION 'Restore the backup from before importing or setting 4K limits to downgrade.';
    END IF;
END $$;
DROP VIEW public.seerr_transfer_reservations;
DROP TABLE public.seerr_transfer_history, public.seerr_transfers;
DELETE FROM _sqlx_migrations WHERE version=123;
COMMIT;

-- Stop the services and back up the database before reverting this migration.
BEGIN;
LOCK TABLE _sqlx_migrations, monitoring_transfers IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 119 AND success AND description = 'monitoring transfer';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0119 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 119 OR (version <> 119 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0119';
    END IF;
END $$;
-- Do not discard an owner's only recovery copy during a downgrade.
DO $$
BEGIN
    IF EXISTS (SELECT FROM monitoring_transfers WHERE restored_at IS NULL AND finalized_at IS NULL) THEN
        RAISE EXCEPTION 'Restore or finalize pending monitoring batches before downgrading';
    END IF;
END $$;
DROP TABLE monitoring_transfers;
DELETE FROM _sqlx_migrations WHERE version = 119;
COMMIT;

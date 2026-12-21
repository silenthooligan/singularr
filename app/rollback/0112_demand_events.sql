-- Stop both services first. Accepted observations protect against duplicate reports.
BEGIN;
LOCK TABLE _sqlx_migrations, demand_events, processing_rules IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 112 AND success AND description = 'demand events';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0112 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 112 OR (version <> 112 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0112';
    END IF;
    IF EXISTS (SELECT FROM demand_events) THEN
        RAISE EXCEPTION 'Rollback would discard recorded demand or replay receipts';
    END IF;
    IF EXISTS (SELECT FROM processing_rules WHERE removed_at IS NULL AND conditions ? 'minDemand') THEN
        RAISE EXCEPTION 'Rollback would leave a rule requiring demand';
    END IF;
END $$;
DROP TABLE demand_events;
DELETE FROM _sqlx_migrations WHERE version = 112;
COMMIT;

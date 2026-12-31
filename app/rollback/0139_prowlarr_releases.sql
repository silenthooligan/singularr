BEGIN;
LOCK TABLE _sqlx_migrations, native_indexers IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=139 AND success AND description='prowlarr releases';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>139 OR (version<>139 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0139 must be the last applied migration';
    END IF;
END $$;
-- What was collected through the indexer manager goes with its sources.
DELETE FROM native_indexers WHERE connector IS NOT NULL;
ALTER TABLE public.native_indexers DROP CONSTRAINT native_indexers_connector_check;
ALTER TABLE public.native_indexers DROP COLUMN connector_indexer;
ALTER TABLE public.native_indexers DROP COLUMN connector;
DELETE FROM _sqlx_migrations WHERE version=139;
COMMIT;

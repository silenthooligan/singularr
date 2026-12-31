-- Stop Singularr before running this script as the migration owner.
-- All log entries remain. An older version cannot retry held imports.
BEGIN;
LOCK TABLE _sqlx_migrations, processing_rule_log IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
        WHERE version = 98 AND success AND description = 'import receipts';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0098 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 98 OR (version <> 98 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0098';
    END IF;
END $$;
DROP INDEX processing_rule_log_import_copy;
ALTER TABLE processing_rule_log DROP COLUMN import_identity;
DELETE FROM _sqlx_migrations WHERE version = 98;
COMMIT;

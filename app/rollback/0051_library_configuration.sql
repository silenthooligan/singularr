-- Stop workspace processes before running as migration owner.
-- Preserve owner choices by refusing a downgrade after a configuration has been saved.
BEGIN;
LOCK TABLE _sqlx_migrations IN ACCESS EXCLUSIVE MODE;
LOCK TABLE owner_library_configurations IN ACCESS EXCLUSIVE MODE;
DO $$ BEGIN
    IF EXISTS (SELECT 1 FROM _sqlx_migrations WHERE version > 51) OR NOT EXISTS (
        SELECT 1 FROM _sqlx_migrations WHERE version=51 AND success AND description='library configuration'
    ) OR EXISTS (SELECT FROM owner_library_configurations) THEN
        RAISE EXCEPTION 'Expected migration 51 with no saved library configurations';
    END IF;
END $$;
DROP VIEW workspace_library_sources;
DROP VIEW owner_library_sections;
DROP TABLE owner_library_configurations;
DELETE FROM _sqlx_migrations WHERE version=51;
COMMIT;

-- Stop workspace processes before running as migration owner.
-- A populated settings table stays dormant until this version is applied again.
BEGIN;
LOCK TABLE _sqlx_migrations IN ACCESS EXCLUSIVE MODE;
LOCK TABLE owner_library_configurations IN ACCESS EXCLUSIVE MODE;
DO $$ BEGIN
    IF EXISTS (SELECT 1 FROM _sqlx_migrations WHERE version > 51) OR NOT EXISTS (
        SELECT 1 FROM _sqlx_migrations WHERE version=51 AND success AND description='library configuration'
    ) THEN
        RAISE EXCEPTION 'Expected migration 51 to be the latest applied migration';
    END IF;
END $$;
DROP VIEW workspace_library_sources;
DROP VIEW owner_library_sections;
DO $$ BEGIN
    IF NOT EXISTS (SELECT FROM owner_library_configurations) THEN
        DROP TABLE owner_library_configurations;
    END IF;
END $$;
DELETE FROM _sqlx_migrations WHERE version=51;
COMMIT;

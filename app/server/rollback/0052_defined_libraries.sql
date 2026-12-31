-- Keep saved definitions available for a subsequent upgrade.
BEGIN;
LOCK TABLE _sqlx_migrations, defined_libraries IN ACCESS EXCLUSIVE MODE;
DO $$ BEGIN
    IF (SELECT max(version) FROM _sqlx_migrations) IS DISTINCT FROM 52
        OR NOT EXISTS (SELECT FROM _sqlx_migrations WHERE version=52 AND success AND description='defined libraries') THEN
        RAISE EXCEPTION 'Expected migration 52 to be the latest applied migration';
    END IF;
    DROP TRIGGER keep_defined_library_revision ON defined_libraries;
    DROP FUNCTION keep_defined_library_revision();
    IF NOT EXISTS (SELECT FROM defined_libraries) THEN
        DROP TABLE defined_library_revisions;
        DROP TABLE defined_libraries;
    END IF;
END $$;
DELETE FROM _sqlx_migrations WHERE version=52;
COMMIT;

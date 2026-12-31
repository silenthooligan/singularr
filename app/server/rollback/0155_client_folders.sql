BEGIN;
LOCK TABLE _sqlx_migrations, client_folders IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=155 AND success AND description='client folders';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>155 OR (version<>155 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0155 must be the last applied migration';
    END IF;
END $$;
DROP TABLE public.client_folders;
DELETE FROM _sqlx_migrations WHERE version=155;
COMMIT;

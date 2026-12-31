-- What was kept of the managers' history is lost. A manager that is still connected has its own.
BEGIN;
LOCK TABLE _sqlx_migrations, manager_history, markers IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=153 AND success AND description='manager history';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>153 OR (version<>153 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0153 must be the last applied migration';
    END IF;
END $$;
DELETE FROM markers WHERE name='history.kept';
DROP TABLE public.manager_history;
DELETE FROM _sqlx_migrations WHERE version=153;
COMMIT;

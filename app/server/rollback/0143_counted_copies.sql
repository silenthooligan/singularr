BEGIN;
LOCK TABLE _sqlx_migrations IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=143 AND success AND description='counted copies';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>143 OR (version<>143 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0143 must be the last applied migration';
    END IF;
END $$;
DROP VIEW public.counted_copies;
DELETE FROM _sqlx_migrations WHERE version=143;
COMMIT;

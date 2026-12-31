-- Stop Singularr first. Older workers cannot enforce an approved edition.
BEGIN;
LOCK TABLE _sqlx_migrations, native_requests IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 103 AND success AND description = 'approval edition';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0103 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 103 OR (version <> 103 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0103';
    END IF;
    IF EXISTS (SELECT FROM native_requests WHERE approved_edition IS NOT NULL) THEN
        RAISE EXCEPTION 'Cannot discard a movie edition chosen at approval';
    END IF;
END $$;
ALTER TABLE native_requests DROP COLUMN approved_edition;
DELETE FROM _sqlx_migrations WHERE version = 103;
COMMIT;

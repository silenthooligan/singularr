-- Stop Singularr first. Only the links are discarded. Cached image files are untouched.
BEGIN;
LOCK TABLE _sqlx_migrations, artwork_references IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 105 AND success AND description = 'artwork references';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0105 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 105 OR (version <> 105 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0105';
    END IF;
END $$;
DROP TABLE artwork_references;
DELETE FROM _sqlx_migrations WHERE version = 105;
COMMIT;

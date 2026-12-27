-- Stop Singularr first. This evidence is recreated by a server pass.
BEGIN;
LOCK TABLE _sqlx_migrations, title_server IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 104 AND success AND description = 'readable movie parts';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0104 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 104 OR (version <> 104 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0104';
    END IF;
END $$;
ALTER TABLE title_server DROP COLUMN readable_movie_parts;
DELETE FROM _sqlx_migrations WHERE version = 104;
COMMIT;

-- Drop the derived Plex episode evidence after stopping the services.
BEGIN;
LOCK TABLE _sqlx_migrations, title_server IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 117 AND success AND description = 'readable episode parts';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0117 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 117 OR (version <> 117 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0117';
    END IF;
END $$;
ALTER TABLE title_server DROP COLUMN readable_episode_parts;
DELETE FROM _sqlx_migrations WHERE version = 117;
COMMIT;

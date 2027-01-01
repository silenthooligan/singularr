-- The version before cannot turn a service's searching on again. Go back in Singularr first, or
-- turn the indexers listed here on in the service itself.
BEGIN;
LOCK TABLE _sqlx_migrations, service_pauses IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 170 AND success AND description = 'service pauses';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0170 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 170 OR (version <> 170 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0170';
    END IF;
    IF EXISTS (SELECT FROM service_pauses) THEN
        RAISE EXCEPTION 'A service is still paused. Turn its searching on again first';
    END IF;
END $$;
DROP TABLE service_pauses;
DELETE FROM _sqlx_migrations WHERE version = 170;
COMMIT;

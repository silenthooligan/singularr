-- Stop both services before rollback. Preserve all recorded checks.
BEGIN;
LOCK TABLE _sqlx_migrations, jobs, movie_rule_sources, movie_rule_observations IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 110 AND success AND description = 'movie rule observations';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0110 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 110 OR (version <> 110 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0110';
    END IF;
    IF EXISTS (SELECT FROM movie_rule_observations) THEN
        RAISE EXCEPTION 'Rollback would discard recorded movie rule checks';
    END IF;
END $$;
DROP TABLE movie_rule_observations, movie_rule_sources;
ALTER TABLE jobs DROP COLUMN automatic;
DELETE FROM _sqlx_migrations WHERE version = 110;
COMMIT;

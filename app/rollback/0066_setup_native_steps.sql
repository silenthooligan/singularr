-- An installation left at one of the Native path's own steps goes back to the one step the
-- earlier version has there; the enum is made again without the two values.
BEGIN;
LOCK TABLE _sqlx_migrations, setup_state IN ACCESS EXCLUSIVE MODE;
DO $$ BEGIN
    IF (SELECT max(version) FROM _sqlx_migrations) IS DISTINCT FROM 66
        OR NOT EXISTS (SELECT FROM _sqlx_migrations WHERE version=66 AND success AND description='setup native steps') THEN
        RAISE EXCEPTION 'Expected migration 66 to be the latest applied migration';
    END IF;
END $$;
UPDATE setup_state SET step = 'integrations' WHERE step::text IN ('downloads', 'indexers');
UPDATE setup_state SET previous_step = 'integrations' WHERE previous_step::text IN ('downloads', 'indexers');
ALTER TYPE setup_step RENAME TO setup_step_0066;
CREATE TYPE setup_step AS ENUM ('path', 'server', 'integrations', 'libraries', 'people', 'review', 'complete');
ALTER TABLE setup_state
    ALTER COLUMN step TYPE setup_step USING step::text::setup_step,
    ALTER COLUMN previous_step TYPE setup_step USING previous_step::text::setup_step;
DROP TYPE setup_step_0066;
DELETE FROM _sqlx_migrations WHERE version=66;
COMMIT;

-- Down script of 0091 (Native flows): the schema as the migrations before it left it. Stop
-- Singularr first, then run this file as the migration owner, the owner of the database's tables
-- (`-U singularr` on a standard installation):
--
--   psql -v ON_ERROR_STOP=1 -U singularr -f server/rollback/0091_native_flows.sql
--
-- It holds its own BEGIN and COMMIT: however it is run, it changes nothing unless every
-- statement succeeds. It refuses, and changes nothing, unless 91 is the last migration applied
-- (by number and by the time it was applied). The Tdarr and plugin versions of each apply, the
-- flows of a flow's other variants and each run's variant go with their columns; the applies and
-- runs stay. Apply a flow of more than one variant again after it: the release before reads
-- only its first flow.
BEGIN;
LOCK TABLE _sqlx_migrations, processing_flow_applies, processing_runs IN ACCESS EXCLUSIVE MODE;

DO $$
DECLARE
    v_installed timestamptz;
BEGIN
    SELECT installed_on INTO v_installed FROM _sqlx_migrations
    WHERE version = 91 AND success AND description = 'native flows';
    IF v_installed IS NULL THEN
        RAISE EXCEPTION 'the down script of 0091 refuses: migration 91 (native flows) is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 91 OR (version <> 91 AND installed_on >= v_installed)) THEN
        RAISE EXCEPTION 'the down script of 0091 refuses: a migration was applied after 91';
    END IF;
END $$;

ALTER TABLE processing_runs DROP COLUMN variant;
ALTER TABLE processing_flow_applies
    DROP COLUMN more_flows,
    DROP COLUMN plugins,
    DROP COLUMN tdarr_version;

DELETE FROM _sqlx_migrations WHERE version = 91;
COMMIT;

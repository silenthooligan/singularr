-- Down script of 0073 (native monitoring): the schema as the migrations before it left it. Stop
-- Singularr first, then run this file as the migration owner, the owner of the database's tables
-- (`-U singularr` on a standard installation):
--
--   psql -v ON_ERROR_STOP=1 -U singularr -f server/rollback/0073_native_monitoring.sql
--
-- It holds its own BEGIN and COMMIT: however it is run, it changes nothing unless every
-- statement succeeds. It refuses, and changes nothing, unless 73 is the last migration applied
-- (by number and by the time it was applied). Every Native library's monitoring choices go with
-- their table. The titles they brought into the catalog stay; those no media server lists and no
-- manager links then stay with nothing holding them, until a media server lists them and drops
-- them again. The version before 0073 has a movie index of an older format, so it builds the
-- index again at its first start.
BEGIN;
LOCK TABLE _sqlx_migrations, defined_libraries IN ACCESS EXCLUSIVE MODE;

DO $$
DECLARE
    v_installed timestamptz;
BEGIN
    SELECT installed_on INTO v_installed FROM _sqlx_migrations
    WHERE version = 73 AND success AND description = 'native monitoring';
    IF v_installed IS NULL THEN
        RAISE EXCEPTION 'the down script of 0073 refuses: migration 73 (native monitoring) is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 73 OR (version <> 73 AND installed_on >= v_installed)) THEN
        RAISE EXCEPTION 'the down script of 0073 refuses: a migration was applied after 73';
    END IF;
END $$;

-- The triggers 0073 put on the libraries, and their function.
DROP TRIGGER native_monitoring_library_added ON defined_libraries;
DROP TRIGGER native_monitoring_library_changed ON defined_libraries;
DROP FUNCTION native_monitoring_library_changed();

-- The choices, with their index, their constraints and their triggers; then the kind check.
DROP TABLE native_monitoring;
DROP FUNCTION native_monitoring_kind();

DELETE FROM _sqlx_migrations WHERE version = 73;
COMMIT;

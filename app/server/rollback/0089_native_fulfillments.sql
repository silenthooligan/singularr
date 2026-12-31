-- Down script of 0089 (Native fulfillments): the schema as the migrations before it left it. Stop
-- Singularr first, then run this file as the migration owner, the owner of the database's tables
-- (`-U singularr` on a standard installation):
--
--   psql -v ON_ERROR_STOP=1 -U singularr -f server/rollback/0089_native_fulfillments.sql
--
-- It holds its own BEGIN and COMMIT: however it is run, it changes nothing unless every
-- statement succeeds. It refuses, and changes nothing, unless 89 is the last migration applied
-- (by number and by the time it was applied). The fulfillments go with their table; the imports
-- and their files stay as they are, those past `placed` (`in_server`, `imported`) included: 0063's
-- checks hold those states. A request a fulfillment made Available keeps its stored state; the
-- events `request_fulfilled` stay in the journal.
BEGIN;
LOCK TABLE _sqlx_migrations IN ACCESS EXCLUSIVE MODE;

DO $$
DECLARE
    v_installed timestamptz;
BEGIN
    SELECT installed_on INTO v_installed FROM _sqlx_migrations
    WHERE version = 89 AND success AND description = 'native fulfillments';
    IF v_installed IS NULL THEN
        RAISE EXCEPTION 'the down script of 0089 refuses: migration 89 (native fulfillments) is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 89 OR (version <> 89 AND installed_on >= v_installed)) THEN
        RAISE EXCEPTION 'the down script of 0089 refuses: a migration was applied after 89';
    END IF;
END $$;

DROP TABLE native_fulfillments;

DELETE FROM _sqlx_migrations WHERE version = 89;
COMMIT;

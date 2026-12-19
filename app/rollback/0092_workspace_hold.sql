-- Down script of 0092 (workspace hold): the schema as the migrations before it left it. Stop
-- Singularr first, then run this file as the migration owner, the owner of the database's tables
-- (`-U singularr` on a standard installation):
--
--   psql -v ON_ERROR_STOP=1 -U singularr -f app/rollback/0092_workspace_hold.sql
--
-- It holds its own BEGIN and COMMIT: however it is run, it changes nothing unless every
-- statement succeeds. It refuses, and changes nothing, unless 92 is the last migration applied
-- (by number and by the time it was applied), and while a restore's hold is open: the version
-- before 0092 would send at its start everything the hold keeps waiting. Resume first (Settings,
-- Resume). The holds go with their table; the restores stay in the journal.
BEGIN;
LOCK TABLE _sqlx_migrations, workspace_holds IN ACCESS EXCLUSIVE MODE;

DO $$
DECLARE
    v_installed timestamptz;
BEGIN
    SELECT installed_on INTO v_installed FROM _sqlx_migrations
    WHERE version = 92 AND success AND description = 'workspace hold';
    IF v_installed IS NULL THEN
        RAISE EXCEPTION 'the down script of 0092 refuses: migration 92 (workspace hold) is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 92 OR (version <> 92 AND installed_on >= v_installed)) THEN
        RAISE EXCEPTION 'the down script of 0092 refuses: a migration was applied after 92';
    END IF;
    IF EXISTS (SELECT FROM workspace_holds WHERE resumed_at IS NULL) THEN
        RAISE EXCEPTION 'the down script of 0092 refuses: a restore''s hold is open; resume first';
    END IF;
END $$;

DROP TABLE workspace_holds;

DELETE FROM _sqlx_migrations WHERE version = 92;
COMMIT;

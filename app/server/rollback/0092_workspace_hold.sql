-- Down script of 0092 (workspace hold): the schema as the migrations before it left it. Stop
-- Singularr first, then run this file as the migration owner, the owner of the database's tables
-- (`-U singularr` on a standard installation):
--
--   psql -v ON_ERROR_STOP=1 -U singularr -f server/rollback/0092_workspace_hold.sql
--
-- It holds its own BEGIN and COMMIT: however it is run, it changes nothing unless every
-- statement succeeds. It refuses, and changes nothing, unless 92 is the last migration applied
-- (by number and by the time it was applied). It also refuses during an unfinished restore
-- and while a hold is pending or open. The version before 0092 would send the waiting work
-- at startup. Finish the restore before any start. For a hold, start the current version
-- and choose Review and resume in the banner. Stop it again before rolling back.
-- The holds go with their table. The restores stay in the journal.
BEGIN;
LOCK TABLE _sqlx_migrations, workspace_holds IN ACCESS EXCLUSIVE MODE;
LOCK TABLE events IN SHARE MODE;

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
    -- The restore creates the marker before loading the backup. Its final
    -- transaction drops it and records the request together.
    IF to_regclass('public.singularr_restore_open') IS NOT NULL THEN
        RAISE EXCEPTION 'the down script of 0092 refuses: an unfinished restore is present';
    END IF;
    IF EXISTS (SELECT FROM workspace_holds WHERE resumed_at IS NULL) THEN
        RAISE EXCEPTION 'the down script of 0092 refuses: a restore''s hold is open; resume first';
    END IF;
    -- Match hold::asked before the first start can write the hold.
    IF EXISTS (
        SELECT FROM events e
        WHERE e.id = (SELECT max(id) FROM events WHERE kind = 'workspace_restored')
          AND (e.body -> 'hold') = 'true'::jsonb
          AND NOT EXISTS (SELECT FROM workspace_holds h WHERE h.restored_event = e.id)
          AND NOT EXISTS (SELECT FROM events r WHERE r.kind = 'workspace_resumed' AND r.id > e.id)
    ) THEN
        RAISE EXCEPTION 'the down script of 0092 refuses: a restore''s hold is pending. Start Singularr and resume first';
    END IF;
END $$;

DROP TABLE workspace_holds;

DELETE FROM _sqlx_migrations WHERE version = 92;
COMMIT;

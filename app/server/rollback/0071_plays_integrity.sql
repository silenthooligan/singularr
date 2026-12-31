-- Down script of 0071 (plays integrity): the plays as the migrations before it left them. Stop
-- Singularr first: this script locks `plays` before `plays_repair_0071`, while the housekeeping's
-- retention and address settings (`plays::store::forget_before`, `forget_addresses`) take the two
-- in the other order, so with Singularr running the two can deadlock (PostgreSQL then ends one of
-- the two; a script it ends changes nothing). Then run this file as the migration owner, the
-- owner of the database's tables (`-U singularr` on a standard installation):
--
--   psql -v ON_ERROR_STOP=1 -U singularr -f server/rollback/0071_plays_integrity.sql
--
-- It holds its own BEGIN and COMMIT: however it is run, it changes nothing unless every
-- statement succeeds. It refuses, and changes nothing, unless 71 is the last migration applied,
-- by version and by time. It puts back each play the repair of 0071 deleted, as it was and under
-- its id, and gives each play the repair changed its server, stop and account as they were
-- before 0071, whatever was written to those three since (`plays_repair_0071`); a play's other
-- columns keep what was written since. The saved copies follow the address and retention
-- settings: a play the retention removed since does not come back, and an address forgotten
-- since stays forgotten. The unique indexes of 0016 come back (one play per entry of a server's
-- history, and per Tautulli row, on one server). `last_seen_at` and `plays_repair_0071` go, and
-- the marker and the row of 71 are deleted, so that 0071 applies again.
--
-- What it cannot give back: where two plays of one server share an entry of its history or a
-- Tautulli row (a source rebuilt or reinstalled since the upgrade numbered its rows again, and
-- each play was kept), the version before 0071 cannot hold them, and the script refuses. The
-- database backup taken before the upgrade is then the way back. The plays' last readings go
-- with their column, and a play the repair did not change that moved since the upgrade to
-- another name of its server (another machine answered for it) stays under that name.
BEGIN;
LOCK TABLE _sqlx_migrations, plays, markers IN ACCESS EXCLUSIVE MODE;

DO $$
DECLARE
    v_installed timestamptz;
BEGIN
    SELECT installed_on INTO v_installed FROM _sqlx_migrations
    WHERE version = 71 AND success AND description = 'plays integrity';
    IF v_installed IS NULL THEN
        RAISE EXCEPTION 'the down script of 0071 refuses: migration 71 (plays integrity) is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 71 OR (version <> 71 AND installed_on >= v_installed)) THEN
        RAISE EXCEPTION 'the down script of 0071 refuses: a migration was applied after 71';
    END IF;
END
$$;
LOCK TABLE plays_repair_0071 IN ACCESS EXCLUSIVE MODE;

-- The plays the repair deleted, as they were. A catalog title deleted since is no title.
INSERT INTO plays
SELECT x.*
FROM plays_repair_0071 r,
     jsonb_populate_record(NULL::plays, r.play || jsonb_build_object('title_id',
         (SELECT t.id FROM titles t WHERE t.id = (r.play ->> 'title_id')::bigint))) AS x
WHERE r.kept IS NOT NULL;

-- The plays the repair changed: their server, stop and account as they were.
UPDATE plays p
SET server = r.play ->> 'server',
    stopped_at = (r.play ->> 'stopped_at')::timestamptz,
    account_id = (r.play ->> 'account_id')::bigint
FROM plays_repair_0071 r
WHERE r.kept IS NULL AND p.id = r.id;

DO $$
BEGIN
    IF EXISTS (SELECT FROM plays WHERE history_id IS NOT NULL
               GROUP BY server, history_id HAVING count(*) > 1)
       OR EXISTS (SELECT FROM plays WHERE tautulli_id IS NOT NULL
                  GROUP BY server, tautulli_id HAVING count(*) > 1) THEN
        RAISE EXCEPTION 'the down script of 0071 refuses: two plays of one server share an entry of its history or a Tautulli row, which the version before 0071 cannot hold; the database backup taken before the upgrade is the way back';
    END IF;
END
$$;

DROP INDEX plays_history;
DROP INDEX plays_tautulli;
CREATE UNIQUE INDEX plays_history ON plays (server, history_id) WHERE history_id IS NOT NULL;
CREATE UNIQUE INDEX plays_tautulli ON plays (server, tautulli_id) WHERE tautulli_id IS NOT NULL;
ALTER TABLE plays DROP COLUMN last_seen_at;
DROP TABLE plays_repair_0071;
DELETE FROM markers WHERE scope = 'plays' AND name = 'repair.0071';
DELETE FROM _sqlx_migrations WHERE version = 71;
COMMIT;

-- Play history survives a moved, rebuilt or reinstalled service (pull request #187).
-- The way back: app/rollback/0071_plays_integrity.sql.

-- A play's own last reading by its sessions: no other writer moves it, and a play's stop is it.
ALTER TABLE plays ADD COLUMN last_seen_at timestamptz;

-- A source's row number names a play only with the play's content: a reinstalled Tautulli or a
-- rebuilt Plex database numbers its rows again, and both plays are kept. Tautulli's rows are
-- Tautulli's whichever media server was configured when they were read. An entry of a server's
-- history is looked up by its id first: on the server, and under the server's retired names.
DROP INDEX plays_history;
DROP INDEX plays_tautulli;
CREATE INDEX plays_history ON plays (history_id, server) WHERE history_id IS NOT NULL;
CREATE INDEX plays_tautulli ON plays (tautulli_id) WHERE tautulli_id IS NOT NULL;

-- Each play the repair below deletes or changes, as it was (`play`, the whole row), by its id. A
-- play deleted keeps the id of the play it is one with (`kept`). The down script puts them back.
-- The copies follow the owner's address and retention settings as the plays do
-- (`plays::store::forget_addresses`, `forget_before`). A migration of the first release after
-- 0.3.0 drops the table.
CREATE TABLE plays_repair_0071 (
    id   bigint PRIMARY KEY,
    kept bigint,
    play jsonb NOT NULL
);

-- The repair of what the defects left, proven from the rows alone. Each play it deletes or
-- changes is kept first, as it was (`plays_repair_0071`). Its counts are kept in the marker
-- `repair.0071` of the scope `plays`; a second run finds nothing to repair and leaves them.
--
-- 1. Twins. A server renamed (`retired:<id>:<...>`) at a new address, or Plex removed while
--    Tautulli was read on, stored each play of a history again. Two rows are one play when they
--    are the same entry of one server's history (its id, item, account and the moment it was
--    marked played; the retired names and the name in use are one server), or the same row of
--    Tautulli (its id, item, user and start). The oldest row is kept. A twin goes only where the
--    kept row holds every source id it holds; one that holds another stays, counted once
--    (`heldByGuard`). Where every twin went, a kept row under a name in use keeps it; one under a
--    retired name takes the name in use among them (the newest), else the newest retired name.
--    A kept row that holds an entry of a server's history takes only a name of that server: its
--    history finds the entry there. Where a twin stays, the kept row keeps its name; one under a
--    retired name then keeps its twins under a name in use too, so that no play is left on a
--    retired name only.
-- 2. A play of a server's history alone has no stop: a rename gave each one, and it goes.
-- 3. The owner's plays Tautulli told of while no Plex server was configured name the owner by
--    Tautulli's id. That id is proven by a play Tautulli alone told of (no entry of a server's
--    history, no session) under the owner account (1) with another user than 1. It is read before
--    the twins go: where Tautulli was configured before Plex, the proof is the row rule 2 deletes.
--    Where one id is proven, the plays of that user under that id get the owner account. Where
--    more are, no play does, and the marker counts them (`ownerIds`).
-- 4. An open play's last reading is its last write, where no reading kept one.
DO $repair$
DECLARE
    removed bigint := 0;
    moved bigint := 0;
    held bigint;
    cleared bigint;
    owner_ids bigint;
    owner_id numeric;
    owners bigint := 0;
    open_plays bigint;
    n bigint;
BEGIN
    CREATE TEMP TABLE plays_twins (
        kept bigint PRIMARY KEY,
        server_now text NOT NULL,
        ids bigint[] NOT NULL,
        gone integer NOT NULL DEFAULT 0,
        moves boolean NOT NULL DEFAULT false
    ) ON COMMIT DROP;
    CREATE TEMP TABLE plays_gone (id bigint PRIMARY KEY, kept bigint NOT NULL) ON COMMIT DROP;
    CREATE TEMP TABLE plays_held (id bigint PRIMARY KEY) ON COMMIT DROP;

    -- The owner's Tautulli id (rule 3), proven on the rows as they are, before any twin goes.
    SELECT count(DISTINCT u), min(u) INTO owner_ids, owner_id
    FROM (SELECT CASE WHEN jsonb_typeof(raw -> 'tautulli' -> 'user_id') = 'number'
                      THEN (raw -> 'tautulli' ->> 'user_id')::numeric END AS u
          FROM plays
          WHERE tautulli_id IS NOT NULL AND history_id IS NULL AND session_id IS NULL
            AND account_id = 1) proof
    WHERE u <> 1;

    FOR rule IN 1..2 LOOP
        IF rule = 1 THEN
            -- Twins of one entry of a server's history. The moment marked played is the entry's
            -- own: a play merged with a followed session or with Tautulli starts when they say.
            INSERT INTO plays_twins (kept, server_now, ids)
            SELECT min(id),
                   (array_agg(server ORDER BY starts_with(server, 'retired:'), id DESC))[1],
                   array_agg(id)
            FROM plays
            WHERE history_id IS NOT NULL AND rating_key IS NOT NULL AND viewed_at IS NOT NULL
            GROUP BY regexp_replace(server, '^retired:(.*):[^:]*$', '\1'), history_id,
                     rating_key, account_id, viewed_at
            HAVING count(*) > 1;
            ANALYZE plays_twins;
        ELSE
            -- Twins of one row of Tautulli, on any server.
            INSERT INTO plays_twins (kept, server_now, ids)
            SELECT min(id),
                   (array_agg(server ORDER BY starts_with(server, 'retired:'), id DESC))[1],
                   array_agg(id)
            FROM plays
            WHERE tautulli_id IS NOT NULL AND rating_key IS NOT NULL
              AND jsonb_typeof(raw -> 'tautulli' -> 'user_id') = 'number'
            GROUP BY tautulli_id, rating_key, raw -> 'tautulli' -> 'user_id', started_at
            HAVING count(*) > 1;
            ANALYZE plays_twins;
            -- A kept row that holds an entry of a server's history keeps a name of that server.
            UPDATE plays_twins t SET server_now = (
                SELECT p.server FROM plays p
                WHERE p.id = ANY(t.ids)
                  AND regexp_replace(p.server, '^retired:(.*):[^:]*$', '\1')
                      = regexp_replace(k.server, '^retired:(.*):[^:]*$', '\1')
                ORDER BY starts_with(p.server, 'retired:'), p.id DESC
                LIMIT 1)
            FROM plays k
            WHERE k.id = t.kept AND k.history_id IS NOT NULL;
        END IF;
        -- A kept row under a name in use keeps it: the repair cannot tell which integration is
        -- configured now.
        UPDATE plays_twins t SET server_now = k.server
        FROM plays k
        WHERE k.id = t.kept AND NOT starts_with(k.server, 'retired:');

        -- The twins that go: the kept row holds every source id each holds.
        INSERT INTO plays_gone (id, kept)
        SELECT d.id, t.kept
        FROM plays_twins t
        JOIN plays k ON k.id = t.kept
        JOIN plays d ON d.id = ANY(t.ids) AND d.id <> t.kept
        WHERE (d.session_id IS NULL OR d.session_id = k.session_id)
          AND (d.history_id IS NULL OR d.history_id = k.history_id)
          AND (d.tautulli_id IS NULL OR d.tautulli_id = k.tautulli_id);
        UPDATE plays_twins t SET gone = g.n
        FROM (SELECT kept, count(*) AS n FROM plays_gone GROUP BY kept) g
        WHERE g.kept = t.kept;
        -- Where a twin stays, the kept row keeps its name. One under a retired name then keeps
        -- its twins under a name in use too: the play is not left on a retired name only.
        DELETE FROM plays_gone g
        USING plays_twins t, plays k, plays d
        WHERE g.kept = t.kept AND k.id = t.kept AND d.id = g.id
          AND t.gone < cardinality(t.ids) - 1
          AND starts_with(k.server, 'retired:') AND NOT starts_with(d.server, 'retired:');
        INSERT INTO plays_held (id)
        SELECT h.id FROM plays_twins t, unnest(t.ids) AS h(id)
        WHERE h.id <> t.kept AND NOT EXISTS (SELECT FROM plays_gone g WHERE g.id = h.id)
        ON CONFLICT (id) DO NOTHING;
        INSERT INTO plays_repair_0071 (id, kept, play)
        SELECT p.id, g.kept, to_jsonb(p) FROM plays p JOIN plays_gone g ON g.id = p.id
        ON CONFLICT (id) DO UPDATE SET kept = EXCLUDED.kept;
        DELETE FROM plays p USING plays_gone g WHERE p.id = g.id;
        GET DIAGNOSTICS n = ROW_COUNT;
        removed := removed + n;

        -- Where every twin went, the kept row takes the name kept for it.
        UPDATE plays_twins t SET moves = true
        FROM plays k
        WHERE k.id = t.kept AND k.server <> t.server_now AND t.gone = cardinality(t.ids) - 1;
        INSERT INTO plays_repair_0071 (id, play)
        SELECT k.id, to_jsonb(k) FROM plays k JOIN plays_twins t ON t.kept = k.id
        WHERE t.moves
        ON CONFLICT (id) DO NOTHING;
        UPDATE plays k SET server = t.server_now
        FROM plays_twins t
        WHERE k.id = t.kept AND t.moves;
        GET DIAGNOSTICS n = ROW_COUNT;
        moved := moved + n;
        TRUNCATE plays_twins, plays_gone;
    END LOOP;
    -- Each twin a guard kept, once, however many rules kept it, unless a later rule deleted it.
    SELECT count(*) INTO held FROM plays_held h WHERE EXISTS (SELECT FROM plays p WHERE p.id = h.id);

    INSERT INTO plays_repair_0071 (id, play)
    SELECT p.id, to_jsonb(p) FROM plays p
    WHERE history_id IS NOT NULL AND session_id IS NULL AND tautulli_id IS NULL
      AND stopped_at IS NOT NULL
    ON CONFLICT (id) DO NOTHING;
    UPDATE plays SET stopped_at = NULL
    WHERE history_id IS NOT NULL AND session_id IS NULL AND tautulli_id IS NULL
      AND stopped_at IS NOT NULL;
    GET DIAGNOSTICS cleared = ROW_COUNT;

    IF owner_ids = 1 THEN
        INSERT INTO plays_repair_0071 (id, play)
        SELECT p.id, to_jsonb(p) FROM plays p
        WHERE p.tautulli_id IS NOT NULL AND p.account_id = owner_id
          AND p.raw -> 'tautulli' -> 'user_id' = to_jsonb(owner_id)
        ON CONFLICT (id) DO NOTHING;
        UPDATE plays SET account_id = 1
        WHERE tautulli_id IS NOT NULL AND account_id = owner_id
          AND raw -> 'tautulli' -> 'user_id' = to_jsonb(owner_id);
        GET DIAGNOSTICS owners = ROW_COUNT;
    END IF;

    UPDATE plays SET last_seen_at = updated_at
    WHERE session_id IS NOT NULL AND stopped_at IS NULL AND last_seen_at IS NULL;
    GET DIAGNOSTICS open_plays = ROW_COUNT;

    INSERT INTO markers (scope, name, value)
    VALUES ('plays', 'repair.0071', jsonb_build_object(
        'at', now(), 'duplicatesRemoved', removed, 'keptMoved', moved, 'heldByGuard', held,
        'stopsCleared', cleared, 'ownerIds', owner_ids, 'ownerRows', owners,
        'openPlays', open_plays))
    ON CONFLICT (scope, name) DO NOTHING;
END
$repair$;

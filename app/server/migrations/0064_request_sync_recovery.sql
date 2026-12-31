-- The request and account passes of a request site recover by themselves and say what they hold.

-- What the passes of a request site keep across runs, one row per site and pass (`requests`,
-- `accounts`). `read_at` is when the pass's last complete read began (its first read's, complete
-- or not): a request made before it that a later read adds was there for that read (the database
-- refused it, a hold removed it, a short listing left it out), and is journaled as a first read.
-- An incomplete read leaves `read_at` as it was. A site with no `requests` row was never read: its
-- first read announces no request. `held` are the Seerr ids stored for the site that the last
-- complete read did not list, while the listing was far shorter than what is stored or held an
-- entry without an id: they are removed once `REPEATS` complete reads in a row listed the same and
-- `HOLD_MINUTES` have passed since those rows were first lacked together (`requests::diff::hold`),
-- or when the owner applies them. `held_since` is when holding began: it stays when the rows held
-- change, and the bell names a hold 30 minutes after it. `held_set_since` is when the rows held
-- now were first lacked together: a read that lacks other rows sets it. The owner's Remove applies
-- a hold only if both times are those the bell named.
CREATE TABLE request_site_reads (
    site            text NOT NULL,
    what            text NOT NULL CHECK (what IN ('requests', 'accounts')),
    read_at         timestamptz NOT NULL DEFAULT now(),
    held            bigint[] NOT NULL DEFAULT '{}' CHECK (
        CASE WHEN coalesce(array_ndims(held), 1) = 1 THEN array_position(held, NULL) IS NULL
             ELSE false END),
    held_reads      integer NOT NULL DEFAULT 0 CHECK (held_reads >= 0),
    held_since      timestamptz,
    held_set_since  timestamptz,
    PRIMARY KEY (site, what),
    CHECK ((cardinality(held) = 0) = (held_since IS NULL)),
    CHECK ((cardinality(held) = 0) = (held_set_since IS NULL))
);

-- The sites read before this version: their next read is no first read, and what it adds that was
-- made before the upgrade is journaled as a first read. A sync that could not write (a short
-- listing that latched, a name the database refused) left such a backlog; its requests tell no
-- channel. The read is set a quarter of an hour back: a request made in the last minutes before
-- the upgrade, which the version before may not have read, is still told.
INSERT INTO request_site_reads (site, what, read_at)
    SELECT DISTINCT site, 'requests', now() - interval '15 minutes' FROM requests;
INSERT INTO request_site_reads (site, what, read_at)
    SELECT DISTINCT site, 'accounts', now() - interval '15 minutes' FROM seerr_users
    ON CONFLICT DO NOTHING;

-- A publisher read that failed: how many in a row the site answered with an error, and the short
-- reason of the last one. A title that keeps failing waits longer each time; a read the site did
-- not answer counts no failure (`requests::ratings`).
ALTER TABLE request_rating_sets
    ADD COLUMN failures integer NOT NULL DEFAULT 0 CHECK (failures >= 0),
    ADD COLUMN error text CHECK (length(error) <= 200);

-- What the portal's login inserts into request_intents: seasons in one list of numbers, none
-- below zero, and a title of at most 1,000 characters. Rows from before are made to fit first: an
-- intent not handled yet whose seasons are no such list (a season that is no number, below zero,
-- or a list of lists) is set failed, and its seasons keep what is a season, in one list.
UPDATE request_intents SET state = 'failed', processed_at = now(),
       outcome = jsonb_build_object('error', 'The request could not be read.')
 WHERE state = 'new'
   AND (coalesce(array_ndims(seasons), 1) <> 1
        OR EXISTS (SELECT FROM unnest(seasons) s WHERE s IS NULL OR s < 0));
UPDATE request_intents
   SET seasons = ARRAY(SELECT u.s FROM unnest(seasons) WITH ORDINALITY AS u(s, n)
                       WHERE u.s >= 0 ORDER BY u.n)
 WHERE coalesce(array_ndims(seasons), 1) <> 1
    OR EXISTS (SELECT FROM unnest(seasons) s WHERE s IS NULL OR s < 0);
UPDATE request_intents SET title = left(title, 1000) WHERE length(title) > 1000;
ALTER TABLE request_intents
    ADD CONSTRAINT request_intents_seasons_numbers CHECK (
        CASE WHEN coalesce(array_ndims(seasons), 1) = 1
             THEN array_position(seasons, NULL) IS NULL AND 0 <= ALL (seasons)
             ELSE false END),
    ADD CONSTRAINT request_intents_title_length CHECK (length(title) <= 1000);

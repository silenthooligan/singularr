-- Down script of 0093 (failed downloads): the schema as the migrations before it left it. Stop
-- Singularr first, then run this file as the migration owner, the owner of the database's tables
-- (`-U singularr` on a standard installation):
--
--   psql -v ON_ERROR_STOP=1 -U singularr -f server/rollback/0093_failed_downloads.sql
--
-- It holds its own BEGIN and COMMIT: however it is run, it changes nothing unless every
-- statement succeeds. It refuses, and changes nothing, unless 93 is the last migration applied
-- (by number and by the time it was applied). The failures go with their table and the first
-- Failed read with its column: a release that failed is no longer refused, and a grab whose
-- download its client still lists holds its scope again, as before 0093. The grabs stay as they
-- are; the events `download_failed` and `failed_release_allowed` stay in the journal.
BEGIN;
LOCK TABLE _sqlx_migrations, native_grabs IN ACCESS EXCLUSIVE MODE;

DO $$
DECLARE
    v_installed timestamptz;
BEGIN
    SELECT installed_on INTO v_installed FROM _sqlx_migrations
    WHERE version = 93 AND success AND description = 'failed downloads';
    IF v_installed IS NULL THEN
        RAISE EXCEPTION 'the down script of 0093 refuses: migration 93 (failed downloads) is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 93 OR (version <> 93 AND installed_on >= v_installed)) THEN
        RAISE EXCEPTION 'the down script of 0093 refuses: a migration was applied after 93';
    END IF;
END $$;

DROP TABLE failed_releases;
ALTER TABLE native_grabs DROP COLUMN failed_seen_at;

DELETE FROM _sqlx_migrations WHERE version = 93;
COMMIT;

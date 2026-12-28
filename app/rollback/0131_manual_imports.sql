BEGIN;
LOCK TABLE _sqlx_migrations, native_imports IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=131 AND success AND description='manual imports';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>131 OR (version<>131 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0131 must be the last applied migration';
    END IF;
    -- The version before places what an open import by hand matched by itself, without the owner.
    IF EXISTS (SELECT FROM native_imports WHERE grab_act_id IS NULL AND closed_at IS NULL) THEN
        RAISE EXCEPTION 'Cancel the open imports started by hand first';
    END IF;
END $$;
DROP INDEX public.native_imports_by_hand;
ALTER TABLE native_imports DROP COLUMN download_added_at;
DELETE FROM _sqlx_migrations WHERE version=131;
COMMIT;

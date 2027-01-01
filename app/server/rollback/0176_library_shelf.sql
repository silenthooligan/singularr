-- The version before cannot bring an archived library's titles back. Bring the libraries back in
-- Singularr first. The order of the sidebar is lost.
BEGIN;
LOCK TABLE _sqlx_migrations, shelved_titles, library_sidebar IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 176 AND success AND description = 'library shelf';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0176 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 176 OR (version <> 176 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0176';
    END IF;
    IF EXISTS (SELECT FROM shelved_titles) THEN
        RAISE EXCEPTION 'An archived library still has titles set aside. Bring it back first';
    END IF;
END $$;
DROP TABLE shelved_titles;
DROP TABLE library_sidebar;
DELETE FROM _sqlx_migrations WHERE version = 176;
COMMIT;

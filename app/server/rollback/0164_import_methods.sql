-- The version before knows no import from a folder and no method of its own.
BEGIN;
LOCK TABLE _sqlx_migrations, native_imports, library_files IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 164 AND success AND description = 'import methods';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0164 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 164 OR (version <> 164 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0164';
    END IF;
    IF EXISTS (SELECT FROM native_imports WHERE protocol = 'folder') THEN
        RAISE EXCEPTION 'Imports from a folder are recorded. Restore a backup instead';
    END IF;
    IF EXISTS (SELECT FROM library_files WHERE link IS NOT NULL) THEN
        RAISE EXCEPTION 'A library holds linked files. Restore a backup instead';
    END IF;
    IF EXISTS (SELECT FROM defined_libraries
               WHERE definition->>'importMode' IN ('symlink', 'move')) THEN
        RAISE EXCEPTION 'Set every library to Copy or Hard link first';
    END IF;
    IF EXISTS (SELECT FROM native_imports WHERE closed_at IS NULL
               AND (method IS NOT NULL OR picked IS NOT NULL OR by_names IS NOT NULL)) THEN
        RAISE EXCEPTION 'Cancel the open imports started by hand first';
    END IF;
END $$;
DROP INDEX library_files_link;
ALTER TABLE library_files DROP COLUMN link;
ALTER TABLE native_imports
    DROP CONSTRAINT native_imports_protocol_check,
    ADD CONSTRAINT native_imports_protocol_check CHECK (protocol IN ('torrent', 'usenet')),
    DROP COLUMN method, DROP COLUMN picked, DROP COLUMN by_names,
    DROP COLUMN origin;
DELETE FROM _sqlx_migrations WHERE version = 164;
COMMIT;

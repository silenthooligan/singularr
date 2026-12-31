-- Stop the services first. Restoring the old version discards the unmatched Plex observations.
BEGIN;
LOCK TABLE _sqlx_migrations, section_evidence IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 115 AND success AND description = 'section evidence';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0115 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 115 OR (version <> 115 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0115';
    END IF;
END $$;
DROP TABLE section_evidence;
DELETE FROM _sqlx_migrations WHERE version = 115;
COMMIT;

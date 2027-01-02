-- Stop the services and back up the database before reverting this migration. Never discard a
-- service's credentials on rollback.
BEGIN;
LOCK TABLE _sqlx_migrations, service_connections IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 178 AND success AND description = 'program connections';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0178 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 178 OR (version <> 178 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0178';
    END IF;
    IF EXISTS (SELECT FROM service_connections
               WHERE service IN ('qbittorrent','transmission','deluge','sabnzbd','nzbget','prowlarr','jackett','tdarr',
                                'jellyfin','emby','tmdb','tvdb')
                 AND sealed IS NOT NULL) THEN
        RAISE EXCEPTION 'Rollback would discard a connected service';
    END IF;
END $$;
DELETE FROM service_connections
 WHERE service IN ('qbittorrent','transmission','deluge','sabnzbd','nzbget','prowlarr','jackett','tdarr',
                                'jellyfin','emby','tmdb','tvdb');
ALTER TABLE service_connections
    DROP CONSTRAINT service_connections_service,
    DROP CONSTRAINT service_connections_fields,
    ADD CONSTRAINT service_connections_service CHECK (service IN ('ai','opensubtitles','whisper',
        'radarr','sonarr','seerr','tautulli','bazarr','maintainerr','cleanuparr')),
    ADD CONSTRAINT service_connections_fields CHECK (
        CASE WHEN service = 'opensubtitles' THEN address IS NULL AND model IS NULL
             ELSE account IS NULL AND (address IS NOT NULL) = (sealed IS NOT NULL)
                  AND (model IS NULL OR service IN ('ai','whisper')) END);
DELETE FROM _sqlx_migrations WHERE version = 178;
COMMIT;

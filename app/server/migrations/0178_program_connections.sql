-- Download clients, indexer managers, Tdarr, Jellyfin and Emby can be connected on the page too. A
-- torrent client or NZBGet can have a user name beside its password. TMDB and TVDB take a key alone.
ALTER TABLE service_connections
    DROP CONSTRAINT service_connections_service,
    DROP CONSTRAINT service_connections_fields,
    ADD CONSTRAINT service_connections_service CHECK (service IN ('ai','opensubtitles','whisper',
        'radarr','sonarr','seerr','tautulli','bazarr','maintainerr','cleanuparr','qbittorrent',
        'transmission','deluge','sabnzbd','nzbget','prowlarr','jackett','tdarr','jellyfin','emby',
        'tmdb','tvdb')),
    ADD CONSTRAINT service_connections_fields CHECK (
        CASE WHEN service = 'opensubtitles' THEN address IS NULL AND model IS NULL
             WHEN service IN ('tmdb','tvdb') THEN address IS NULL AND account IS NULL AND model IS NULL
             ELSE (address IS NOT NULL) = (sealed IS NOT NULL)
                  AND (account IS NULL OR service IN ('qbittorrent','transmission','nzbget'))
                  AND (model IS NULL OR service IN ('ai','whisper')) END);

-- The services that do one of Singularr's jobs can be connected on the page too. Each has an address,
-- and a key where it asks for one.
DO $$
DECLARE
    rule text;
BEGIN
    FOR rule IN SELECT conname FROM pg_constraint
                 WHERE conrelid = 'service_connections'::regclass AND contype = 'c'
    LOOP
        EXECUTE format('ALTER TABLE service_connections DROP CONSTRAINT %I', rule);
    END LOOP;
END $$;
ALTER TABLE service_connections
    ADD CONSTRAINT service_connections_service CHECK (service IN ('ai','opensubtitles','whisper',
        'radarr','sonarr','seerr','tautulli','bazarr','maintainerr','cleanuparr')),
    ADD CONSTRAINT service_connections_revision CHECK (revision > 0),
    ADD CONSTRAINT service_connections_resting CHECK (sealed IS NOT NULL
        OR (address IS NULL AND account IS NULL AND model IS NULL)),
    ADD CONSTRAINT service_connections_fields CHECK (
        CASE WHEN service = 'opensubtitles' THEN address IS NULL AND model IS NULL
             ELSE account IS NULL AND (address IS NOT NULL) = (sealed IS NOT NULL)
                  AND (model IS NULL OR service IN ('ai','whisper')) END);

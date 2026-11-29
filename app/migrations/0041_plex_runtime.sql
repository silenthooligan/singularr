-- Endpoint provenance of the active read models. The digest excludes credentials.
CREATE TABLE plex_runtime (
    singleton boolean PRIMARY KEY CHECK (singleton),
    revision bigint NOT NULL,
    integration text,
    endpoint_hash text,
    credential_hash text,
    CHECK ((integration IS NULL) = (endpoint_hash IS NULL))
);
INSERT INTO plex_runtime (singleton, revision) VALUES (true, -1);

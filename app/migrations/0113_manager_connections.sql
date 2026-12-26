-- Optional owner-maintained credentials for approved, read-only manager endpoints.
-- A connection never supersedes an installation credential or transfers to a new URL.
CREATE TABLE manager_connections (
    manager text PRIMARY KEY,
    kind text NOT NULL CHECK (kind IN ('radarr','sonarr')),
    endpoint text NOT NULL,
    display_name text,
    revision bigint NOT NULL CHECK (revision > 0),
    sealed_key bytea NOT NULL
);
CREATE UNIQUE INDEX manager_connection_names ON manager_connections(lower(display_name));
REVOKE ALL ON TABLE manager_connections FROM PUBLIC;

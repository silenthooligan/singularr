-- The generated install identifier binds the sealed credential to this database. Keep
-- a tombstone after disconnect so a stale tab can never replace a later enrollment.
CREATE TABLE plex_connection (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    installation uuid NOT NULL DEFAULT gen_random_uuid(),
    revision bigint NOT NULL DEFAULT 0 CHECK (revision >= 0),
    endpoint text,
    sealed_token bytea,
    CHECK ((endpoint IS NULL) = (sealed_token IS NULL))
);
INSERT INTO plex_connection (singleton) VALUES (true);
REVOKE ALL ON TABLE plex_connection FROM PUBLIC;

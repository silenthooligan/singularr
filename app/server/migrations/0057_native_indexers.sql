CREATE TABLE native_indexers (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    name text NOT NULL,
    protocol text NOT NULL CHECK (protocol IN ('torznab','newznab')),
    endpoint text NOT NULL UNIQUE,
    enabled boolean NOT NULL DEFAULT true,
    sealed_key bytea
);

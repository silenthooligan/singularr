-- Services the owner connects on the page: where they are, and what they are called with. A
-- disconnected one keeps its row and its count of changes, and nothing else.
CREATE TABLE service_connections (
    service text PRIMARY KEY CHECK (service IN ('ai','opensubtitles','whisper')),
    address text,
    account text,
    model text,
    revision bigint NOT NULL CHECK (revision > 0),
    -- Its key and password, sealed for this service, address, account and revision. Without either
    -- the seal is still there: it vouches for the address.
    sealed bytea,
    changed_at timestamptz NOT NULL DEFAULT now(),
    CHECK (sealed IS NOT NULL OR (address IS NULL AND account IS NULL AND model IS NULL)),
    CHECK (CASE WHEN service = 'opensubtitles' THEN address IS NULL AND model IS NULL
                ELSE account IS NULL AND (address IS NOT NULL) = (sealed IS NOT NULL) END)
);
REVOKE ALL ON TABLE service_connections FROM PUBLIC;

-- A bounded history of scoring inputs. No transport records or saved links.
CREATE TABLE native_decisions (
    id text PRIMARY KEY CHECK (id ~ '^[a-f0-9]{64}$'),
    recorded_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    evidence text NOT NULL CHECK (octet_length(evidence) BETWEEN 1 AND 524288)
);
CREATE INDEX native_decisions_recent ON native_decisions (recorded_at DESC, id);
REVOKE ALL ON TABLE native_decisions FROM PUBLIC;

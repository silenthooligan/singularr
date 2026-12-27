-- A bounded account of Plex titles that the accepted listing could not link.
-- A missing cache row is unknown coverage, including after an upgrade.
CREATE TABLE section_evidence (
    library text PRIMARY KEY REFERENCES libraries(id) ON DELETE CASCADE,
    observed_at timestamptz NOT NULL,
    total bigint NOT NULL CHECK (total >= 0),
    unmatched jsonb NOT NULL CHECK (jsonb_typeof(unmatched) = 'array' AND jsonb_array_length(unmatched) <= 5000)
);
REVOKE ALL ON TABLE section_evidence FROM PUBLIC;

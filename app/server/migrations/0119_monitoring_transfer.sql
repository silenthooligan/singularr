-- A private recovery record per batch. Keep only local choices and identities.
CREATE TABLE monitoring_transfers (
    id bigserial PRIMARY KEY,
    target text NOT NULL REFERENCES defined_libraries(id),
    manager text NOT NULL,
    kind text NOT NULL CHECK (kind IN ('movie','show')),
    titles bigint[] NOT NULL,
    before_rows jsonb NOT NULL,
    after_rows jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    finalized_at timestamptz,
    restored_at timestamptz
);
CREATE INDEX monitoring_transfers_open ON monitoring_transfers(target,id) WHERE restored_at IS NULL AND finalized_at IS NULL;

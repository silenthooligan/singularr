-- Receipts survive a title's removal or a key's revocation. Neither may make
-- an already accepted delivery eligible again. The owner uses sender 0.
CREATE TABLE demand_events (
    delivery_id text PRIMARY KEY,
    sender bigint NOT NULL CHECK (sender >= 0),
    title_id bigint NOT NULL,
    title_key text NOT NULL,
    observed_at timestamptz NOT NULL,
    received_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX demand_events_recent ON demand_events (title_id, observed_at DESC);
CREATE INDEX demand_events_cleanup ON demand_events (received_at, delivery_id);

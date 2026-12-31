-- Background and interactive lookups share the provider's cooldown across replicas.
CREATE TABLE request_rating_windows (
    connector text PRIMARY KEY,
    next_batch_at timestamptz NOT NULL DEFAULT '-infinity',
    blocked_until timestamptz NOT NULL DEFAULT '-infinity'
);

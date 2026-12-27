-- This cache maps a provider image and size to a retained file. A reader
-- must resolve the current title separately before it can use the file.
CREATE TABLE artwork_references (
    source text PRIMARY KEY CHECK (source ~ '^[0-9a-f]{64}$'),
    artwork text NOT NULL CHECK (artwork ~ '^[0-9a-f]{64}$'),
    stored_at timestamptz NOT NULL DEFAULT clock_timestamp()
);

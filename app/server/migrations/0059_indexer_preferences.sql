-- Existing feeds keep their previous search behavior.
ALTER TABLE native_indexers ADD COLUMN preferences jsonb NOT NULL DEFAULT '{}'::jsonb;
ALTER TABLE release_collectors ADD COLUMN hourly_limit integer NOT NULL DEFAULT 0 CHECK (hourly_limit BETWEEN 0 AND 100000);

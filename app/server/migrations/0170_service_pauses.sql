-- A connected service whose own searching Singularr turned off while it does the job: what was on,
-- so that going back turns on exactly that. The row goes when it is on again.
CREATE TABLE service_pauses (
    integration text PRIMARY KEY,
    -- [{id, name, rss, search}]: its indexers as they were.
    indexers    jsonb NOT NULL CHECK (jsonb_typeof(indexers) = 'array'),
    paused_at   timestamptz NOT NULL DEFAULT now(),
    actor       text NOT NULL
);

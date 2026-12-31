-- The processing controller's flows (docs/processing-controller.md, section 14): what a person
-- edits to say what processing does to a file. A flow is kept with every version it had (a run
-- names the version it ran with), the source its current version came from, and every time it
-- was written to Tdarr. The processing module owns these tables.
--
-- The number is the next free one on this branch. The Guides branch takes 0031 too: the one
-- that merges second takes the next number then.

-- processing ---------------------------------------------------------------------------------
CREATE TABLE processing_flows (
    -- Lowercase letters, digits and hyphens: Tdarr's ids are made of it (singularr-<key>).
    key             text PRIMARY KEY CHECK (key ~ '^[a-z0-9]([a-z0-9-]{0,46}[a-z0-9])?$'),
    name            text NOT NULL,
    current_version integer NOT NULL,
    -- Where the current version came from: the pinned folder (`file`), a flow file imported
    -- (`import`), a save in the interface (`saved`).
    source          text NOT NULL CHECK (source IN ('file', 'import', 'saved')),
    created_at      timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now()
);

-- Every version of a flow as it was saved: the flow in its JSON form, who saved it
-- (`user:<email>`, or `file:<name>` for a version read from the pinned folder) and when.
CREATE TABLE processing_flow_versions (
    key        text NOT NULL REFERENCES processing_flows (key) ON DELETE CASCADE,
    version    integer NOT NULL,
    body       jsonb NOT NULL,
    steps_hash text NOT NULL,
    author     text NOT NULL,
    at         timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (key, version)
);

-- Each time a flow version was written to a Tdarr: the flow and libraries written, their hash,
-- the act that wrote them. Apply (part P3) writes these; this part only reads them.
CREATE TABLE processing_flow_applies (
    id          bigserial PRIMARY KEY,
    key         text NOT NULL REFERENCES processing_flows (key) ON DELETE CASCADE,
    version     integer NOT NULL,
    integration text NOT NULL,
    flow        jsonb NOT NULL,
    libraries   jsonb NOT NULL,
    hash        text NOT NULL,
    act_id      bigint REFERENCES acts (id) ON DELETE SET NULL,
    applied_at  timestamptz NOT NULL DEFAULT now(),
    applied_by  text NOT NULL,
    FOREIGN KEY (key, version) REFERENCES processing_flow_versions (key, version) ON DELETE CASCADE
);

CREATE INDEX processing_flow_applies_key ON processing_flow_applies (key, applied_at DESC);

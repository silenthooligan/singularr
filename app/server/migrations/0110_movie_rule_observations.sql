-- Only a due schedule supplies evidence. Existing jobs and owner requests
-- run the usual checks without extending an observation period.
ALTER TABLE jobs ADD COLUMN automatic boolean NOT NULL DEFAULT false;

-- A connector can be replaced without changing its ID. The first complete
-- inventory establishes its identity even when no rule is enabled. The
-- baseline follows the lifetime of the inventory it describes. A new
-- baseline must never reuse an earlier period, even for the same ID.
CREATE TABLE movie_rule_sources (
    inventory text PRIMARY KEY,
    source text NOT NULL,
    identity_hash text NOT NULL,
    generation bigserial NOT NULL,
    marker text,
    site text,
    pass text,
    CHECK ((marker IS NOT NULL AND site IS NULL AND pass IS NULL)
        OR (marker IS NULL AND site IS NOT NULL AND pass IS NOT NULL)),
    FOREIGN KEY (source, marker) REFERENCES markers(scope, name) ON DELETE CASCADE,
    FOREIGN KEY (site, pass) REFERENCES request_site_reads(site, what) ON DELETE CASCADE
);

-- Keep a summary of each current check. No media identifiers, credentials
-- or folder names. New settings replace the period on its next good read.
CREATE TABLE movie_rule_observations (
    source text NOT NULL,
    manager text NOT NULL,
    rule text NOT NULL CHECK (rule IN ('runtime', 'folder', 'tags', 'approval4k')),
    revision text NOT NULL,
    first_at timestamptz NOT NULL,
    last_at timestamptz NOT NULL CHECK (last_at >= first_at),
    largest_gap_seconds bigint NOT NULL CHECK (largest_gap_seconds >= 0),
    passes bigint NOT NULL CHECK (passes > 0),
    previews bigint NOT NULL CHECK (previews >= 0),
    PRIMARY KEY (source, manager, rule)
);

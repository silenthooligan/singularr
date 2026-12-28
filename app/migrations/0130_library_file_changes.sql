-- Files of a Native library the owner renamed or deleted, and what became of them. A deleted file
-- stays in the library's recovery folder until its days have passed, and comes back until then.
CREATE TABLE native_file_changes (
    -- The worker knows the change by it.
    id           text PRIMARY KEY,
    act_id       bigint NOT NULL UNIQUE REFERENCES acts (id),
    library_id   text NOT NULL,
    kind         text NOT NULL CHECK (kind IN ('movie', 'show')),
    tmdb_id      bigint NOT NULL,
    title        text NOT NULL,
    action       text NOT NULL CHECK (action IN ('rename', 'delete')),
    -- Each file as the review showed it: its name, its new one, its size, its episodes and cut.
    files        jsonb NOT NULL,
    bytes        bigint NOT NULL,
    -- What the worker moves.
    change       jsonb NOT NULL,
    -- The movie or the episodes no longer looked for once it is done, and those whose choice
    -- changed then, each with its choice before.
    stop         jsonb NOT NULL DEFAULT '[]',
    stopped      jsonb NOT NULL DEFAULT '[]',
    asked_by     text NOT NULL,
    asked_at     timestamptz NOT NULL DEFAULT now(),
    done_at      timestamptz,
    -- The act that takes it back, and when it did.
    undo_act_id  bigint REFERENCES acts (id),
    undone_at    timestamptz,
    -- The deleted files removed for good.
    purged_at    timestamptz,
    purged_bytes bigint,
    -- Why they stay, when their removal was refused, and the last try.
    kept_why     text,
    tried_at     timestamptz
);
CREATE INDEX native_file_changes_title ON native_file_changes (library_id, kind, tmdb_id, asked_at DESC);
CREATE INDEX native_file_changes_kept ON native_file_changes (library_id, done_at)
    WHERE action = 'delete' AND purged_at IS NULL AND undone_at IS NULL;

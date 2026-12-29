-- Movies and seasons of a Native library removed by the owner's rules: watched some days ago, or not
-- played for a long time (#677). No row in library_retention means off.
CREATE TABLE library_retention (
    library_id    text PRIMARY KEY REFERENCES defined_libraries (id),
    -- trial: the list of what would leave, and nothing removed.
    mode          text NOT NULL CHECK (mode IN ('off', 'trial', 'on')),
    -- requested: only what viewers asked for, never what the owner asked for too.
    scope         text NOT NULL CHECK (scope IN ('requested', 'everything')),
    -- Days after the last play once every file was watched, and days without a play. NULL: not a reason.
    watched_days  integer CHECK (watched_days BETWEEN 0 AND 365),
    unplayed_days integer CHECK (unplayed_days BETWEEN 30 AND 3650),
    -- The least time a title is on the list before it goes.
    notice_days   integer NOT NULL CHECK (notice_days BETWEEN 1 AND 90),
    -- Removals in any 24 hours.
    daily_limit   integer NOT NULL CHECK (daily_limit BETWEEN 1 AND 100),
    revision      bigint NOT NULL DEFAULT 1,
    changed_by    text NOT NULL,
    changed_at    timestamptz NOT NULL DEFAULT now(),
    -- The last pass, and why it removed nothing.
    passed_at     timestamptz,
    problem       text
);

-- A movie (no season) or a season that leaves, and one that left.
CREATE TABLE library_leaving (
    id          bigserial PRIMARY KEY,
    library_id  text NOT NULL REFERENCES library_retention (library_id) ON DELETE CASCADE,
    kind        text NOT NULL CHECK (kind IN ('movie', 'show')),
    tmdb_id     bigint NOT NULL,
    title       text NOT NULL,
    season      integer,
    reason      text NOT NULL CHECK (reason IN ('watched', 'unplayed')),
    files       bigint NOT NULL,
    bytes       bigint NOT NULL,
    added_at    timestamptz NOT NULL,
    played_at   timestamptz,
    -- Who asked for it, by name.
    asked_for   text[] NOT NULL DEFAULT '{}',
    listed_at   timestamptz NOT NULL DEFAULT now(),
    leaves_at   timestamptz NOT NULL,
    -- Why it stays for now, when a season's episodes were last checked, and when a removal that was
    -- refused is tried again.
    problem     text,
    checked_at  timestamptz,
    retry_at    timestamptz,
    -- Its removal: the deletions it is made of (native_file_changes.id), and when they were done.
    removing_at timestamptz,
    changes     text[] NOT NULL DEFAULT '{}',
    removed_at  timestamptz,
    restored_at timestamptz
);
CREATE UNIQUE INDEX library_leaving_open ON library_leaving (library_id, kind, tmdb_id, season)
    NULLS NOT DISTINCT WHERE removed_at IS NULL AND restored_at IS NULL;
CREATE INDEX library_leaving_removed ON library_leaving (library_id, removing_at DESC)
    WHERE removing_at IS NOT NULL;

-- What the rules never touch: the owner said so, or brought it back. No season: the whole title.
CREATE TABLE library_keeps (
    library_id text NOT NULL REFERENCES library_retention (library_id) ON DELETE CASCADE,
    kind       text NOT NULL CHECK (kind IN ('movie', 'show')),
    tmdb_id    bigint NOT NULL,
    season     integer,
    title      text NOT NULL,
    kept_by    text NOT NULL,
    kept_at    timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT library_keeps_scope UNIQUE NULLS NOT DISTINCT (library_id, kind, tmdb_id, season)
);

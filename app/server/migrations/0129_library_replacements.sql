-- Better files for a Native library without the owner at each one, and an end for the originals
-- they replaced. Nothing changes until the owner says so: upgrades off, each replacement asked,
-- every original kept.
ALTER TABLE native_search_schedules
    -- The library's searches also cover titles held below their quality target.
    ADD COLUMN upgrades      boolean NOT NULL DEFAULT false,
    ADD COLUMN replace_mode  text NOT NULL DEFAULT 'ask' CHECK (replace_mode IN ('ask', 'auto')),
    -- Files replaced without asking in any 24 hours.
    ADD COLUMN replace_limit integer NOT NULL DEFAULT 10 CHECK (replace_limit BETWEEN 1 AND 200),
    -- Days a replaced original is kept. NULL: until the owner removes it.
    ADD COLUMN keep_days     integer CHECK (keep_days BETWEEN 1 AND 365),
    -- When keep_days was last changed: no original goes sooner than that many days after it.
    ADD COLUMN keep_since    timestamptz NOT NULL DEFAULT now();

-- A held movie or episode below its target, not a missing one.
ALTER TABLE native_search_checks ADD COLUMN upgrade boolean NOT NULL DEFAULT false;

-- Why a better file was not placed by itself, and when it is looked at again.
ALTER TABLE native_imports
    ADD COLUMN replace_problem text,
    ADD COLUMN replace_next_at timestamptz;

-- Each file a confirmed replacement put in a library, and what became of its original.
CREATE TABLE native_replacements (
    act_id        bigint PRIMARY KEY REFERENCES acts (id),
    import_id     bigint NOT NULL REFERENCES native_imports (id),
    ordinal       integer NOT NULL,
    library_id    text NOT NULL,
    kind          text NOT NULL CHECK (kind IN ('movie', 'show')),
    tmdb_id       bigint NOT NULL,
    title         text NOT NULL,
    season        integer,
    episodes      integer[] NOT NULL DEFAULT '{}',
    edition       text,
    -- Placed without a confirmation, within the library's limit.
    automatic     boolean NOT NULL,
    -- Why it is better, in words.
    reason        text NOT NULL,
    release       text NOT NULL,
    original      text NOT NULL,
    original_bytes bigint NOT NULL,
    installed     text NOT NULL,
    bytes         bigint NOT NULL,
    placement     jsonb NOT NULL,
    replaced_at   timestamptz NOT NULL,
    -- The kept file removed: the original, or the replacement once the original came back.
    released_at   timestamptz,
    released_bytes bigint,
    -- Why it stays, when its removal was refused, and the last try.
    kept_why      text,
    tried_at      timestamptz,
    -- The act that brings the original back, and when it did.
    undo_act_id   bigint REFERENCES acts (id),
    undone_at     timestamptz
);
CREATE INDEX native_replacements_title ON native_replacements (library_id, kind, tmdb_id, act_id DESC);
CREATE INDEX native_replacements_kept ON native_replacements (library_id, replaced_at)
    WHERE released_at IS NULL;

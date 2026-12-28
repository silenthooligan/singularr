-- Searches nobody pressed, for what a Native library's monitoring choices still miss. No row in
-- native_search_schedules means off: a library searches by itself only once the owner says so.
CREATE TABLE native_search_schedules (
    library_id   text PRIMARY KEY REFERENCES defined_libraries (id),
    -- trial: the whole decision, and nothing sent.
    mode         text NOT NULL CHECK (mode IN ('off', 'trial', 'on')),
    -- Where a search goes when the collected releases hold nothing to take. Requests and the
    -- searches after a failed download use it too, whatever the mode.
    live_source  text NOT NULL CHECK (live_source IN ('none', 'direct', 'prowlarr')),
    -- Live searches in any 24 hours.
    daily_limit  integer NOT NULL CHECK (daily_limit BETWEEN 1 AND 1000),
    -- The least time before the live source is asked for the same movie or episode again.
    repeat_hours integer NOT NULL CHECK (repeat_hours BETWEEN 6 AND 2160),
    revision     bigint NOT NULL DEFAULT 1,
    changed_by   text NOT NULL,
    changed_at   timestamptz NOT NULL DEFAULT now(),
    -- The last collected release (release_changes.seq) held against the wanted titles.
    collected_to bigint NOT NULL DEFAULT 0,
    -- The last pass, and why it searched nothing.
    passed_at    timestamptz,
    problem      text
);

-- The monitored titles, each read again when due: its dates and files decide what is wanted.
CREATE TABLE native_search_titles (
    library_id text NOT NULL REFERENCES native_search_schedules (library_id) ON DELETE CASCADE,
    tmdb_id    bigint NOT NULL,
    -- What a collected release names it by.
    title_key  text,
    tvdb_id    bigint,
    imdb_id    bigint,
    read_at    timestamptz NOT NULL DEFAULT now(),
    next_at    timestamptz NOT NULL,
    problem    text,
    PRIMARY KEY (library_id, tmdb_id)
);

-- One movie or episode that was found missing, and what its last search came to.
CREATE TABLE native_search_checks (
    id            bigserial PRIMARY KEY,
    library_id    text NOT NULL REFERENCES native_search_schedules (library_id) ON DELETE CASCADE,
    tmdb_id       bigint NOT NULL,
    season        integer,
    episode       integer,
    -- When it aired or came out.
    out_on        date,
    -- False once it is held or no longer monitored. Its last result stays for the owner.
    wanted        boolean NOT NULL DEFAULT true,
    wanted_at     timestamptz NOT NULL DEFAULT now(),
    -- A collected release may fit it: its next search reads those first.
    collected_due boolean NOT NULL DEFAULT true,
    -- When the live source was last asked.
    live_at       timestamptz,
    hold_until    timestamptz,
    checked_at    timestamptz,
    source        text,
    outcome       text CHECK (outcome IN ('taken', 'trial', 'nothing', 'held', 'notSent', 'error')),
    reason        text,
    release       text,
    act_id        bigint REFERENCES acts (id),
    CONSTRAINT native_search_checks_scope
        UNIQUE NULLS NOT DISTINCT (library_id, tmdb_id, season, episode),
    CHECK ((season IS NULL) = (episode IS NULL))
);
CREATE INDEX native_search_checks_result ON native_search_checks (library_id, checked_at DESC)
    WHERE checked_at IS NOT NULL;

-- Each live search, so the daily limit holds across a restart. Rows older than two days go.
CREATE TABLE native_live_searches (
    id         bigserial PRIMARY KEY,
    library_id text NOT NULL REFERENCES native_search_schedules (library_id) ON DELETE CASCADE,
    asked_at   timestamptz NOT NULL DEFAULT clock_timestamp(),
    -- For something out in the last two weeks: every fourth turn goes to what waited longest.
    recent     boolean NOT NULL
);
CREATE INDEX native_live_searches_time ON native_live_searches (library_id, asked_at DESC);

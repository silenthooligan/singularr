-- The subtitles Singularr looks for by itself at a provider (#662). No row in subtitle_schedules
-- means off: a library is searched for only once the owner says so.
CREATE TABLE subtitle_schedules (
    library_id   text PRIMARY KEY REFERENCES defined_libraries (id),
    -- trial: the whole choice, and nothing downloaded.
    mode         text NOT NULL CHECK (mode IN ('off', 'trial', 'on')),
    -- [{"language": "en", "form": "full"}]. full: the whole dialogue, with or without captions for
    -- the hearing impaired; sdh: with them; forced: only the foreign parts.
    wanted       jsonb NOT NULL,
    -- The tracks inside a video that count: any, only text, or none.
    embedded     text NOT NULL DEFAULT 'any' CHECK (embedded IN ('any', 'text', 'none')),
    least        integer NOT NULL DEFAULT 72 CHECK (least BETWEEN 0 AND 100),
    -- Also those a machine translated.
    machine      boolean NOT NULL DEFAULT false,
    -- Downloads in any 24 hours.
    daily_limit  integer NOT NULL DEFAULT 20 CHECK (daily_limit BETWEEN 1 AND 1000),
    revision     bigint NOT NULL DEFAULT 1,
    changed_by   text NOT NULL,
    changed_at   timestamptz NOT NULL DEFAULT now(),
    -- When its videos were last listed, the last pass, and why it searched nothing.
    listed_at    timestamptz,
    passed_at    timestamptz,
    problem      text
);

-- A library's videos and what was read of each: its length, its hash and its subtitles.
CREATE TABLE subtitle_videos (
    id         bigserial PRIMARY KEY,
    library_id text NOT NULL REFERENCES defined_libraries (id),
    kind       text NOT NULL CHECK (kind IN ('movie', 'show')),
    tmdb_id    bigint NOT NULL,
    title      text NOT NULL,
    season     integer,
    episodes   integer[] NOT NULL DEFAULT '{}',
    edition    text,
    path       text NOT NULL,
    bytes      bigint NOT NULL,
    added_at   timestamptz NOT NULL,
    read_at    timestamptz,
    next_at    timestamptz NOT NULL DEFAULT now(),
    seconds    double precision,
    fps        double precision,
    hash       text,
    tracks     jsonb,
    -- Why nothing is looked for: it could not be read, or its subtitles are not known.
    problem    text,
    -- The schedule's revision its wants were worked out for.
    revision   bigint NOT NULL DEFAULT 0,
    UNIQUE (library_id, path)
);
CREATE INDEX subtitle_videos_due ON subtitle_videos (library_id, next_at);

-- One wanted subtitle of a video, whether it is missing, and what its last search came to.
CREATE TABLE subtitle_wants (
    id          bigserial PRIMARY KEY,
    video_id    bigint NOT NULL REFERENCES subtitle_videos (id) ON DELETE CASCADE,
    language    text NOT NULL,
    form        text NOT NULL CHECK (form IN ('full', 'sdh', 'forced')),
    missing     boolean NOT NULL,
    searches    integer NOT NULL DEFAULT 0,
    searched_at timestamptz,
    next_at     timestamptz NOT NULL DEFAULT now(),
    outcome     text CHECK (outcome IN ('taken', 'trial', 'nothing', 'error')),
    reason      text,
    -- The best one it found: its release, its score and what that is made of.
    offer       jsonb,
    act_id      bigint REFERENCES acts (id),
    UNIQUE (video_id, language, form)
);
CREATE INDEX subtitle_wants_due ON subtitle_wants (next_at) WHERE missing;

-- A provider's subtitle that is not taken again for a movie or an episode: it was not one, it did
-- not fit, or the owner removed it.
CREATE TABLE subtitle_refusals (
    kind       text NOT NULL CHECK (kind IN ('movie', 'show')),
    tmdb_id    bigint NOT NULL,
    season     integer,
    episode    integer,
    file_id    bigint NOT NULL,
    why        text NOT NULL,
    refused_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT subtitle_refusals_scope
        UNIQUE NULLS NOT DISTINCT (kind, tmdb_id, season, episode, file_id)
);

-- Each download asked for, counted before it is asked for, so a limit holds across a restart. Gone
-- again when the provider gave nothing out.
CREATE TABLE subtitle_downloads (
    act_id      bigint PRIMARY KEY REFERENCES acts (id),
    library_id  text NOT NULL,
    file_id     bigint NOT NULL,
    -- Asked for by the library's schedule, not by the owner.
    scheduled   boolean NOT NULL,
    asked_at    timestamptz NOT NULL DEFAULT clock_timestamp(),
    subtitle_id bigint REFERENCES library_subtitles (id)
);
CREATE INDEX subtitle_downloads_time ON subtitle_downloads (library_id, asked_at DESC);

-- What the provider's account may still download, and until when nothing is asked of it.
CREATE TABLE subtitle_provider (
    id         text PRIMARY KEY CHECK (id = 'opensubtitles'),
    remaining  bigint,
    allowed    bigint,
    resets_at  timestamptz,
    read_at    timestamptz,
    hold_until timestamptz,
    problem    text
);

-- What was found this way is written and kept like a download's own subtitles.
ALTER TABLE library_subtitles DROP CONSTRAINT library_subtitles_source_check;
ALTER TABLE library_subtitles ADD CONSTRAINT library_subtitles_source_check
    CHECK (source IN ('download', 'opensubtitles'));
ALTER TABLE library_subtitles
    ADD COLUMN file_id bigint,
    ADD COLUMN score   integer;

-- Found subtitles are timed against the sound of their video, a Whisper service writes down those
-- nobody offers, and weak ones are replaced by better ones (#665).
ALTER TABLE subtitle_schedules
    -- A found subtitle is held against the sound of its video before it is written.
    ADD COLUMN timing       boolean NOT NULL DEFAULT true,
    -- transcribe: only in the language spoken; translate: also into English.
    ADD COLUMN whisper      text NOT NULL DEFAULT 'off'
        CHECK (whisper IN ('off', 'transcribe', 'translate')),
    -- Days a weak subtitle is searched for again. 0: never.
    ADD COLUMN upgrade_days integer NOT NULL DEFAULT 7 CHECK (upgrade_days BETWEEN 0 AND 90);

-- The language of a video's dialogue, as its track names it.
ALTER TABLE subtitle_videos ADD COLUMN spoken text;

ALTER TABLE library_subtitles DROP CONSTRAINT library_subtitles_source_check;
ALTER TABLE library_subtitles
    ADD CONSTRAINT library_subtitles_source_check
        CHECK (source IN ('download', 'opensubtitles', 'whisper')),
    -- What the sound of the video said of its timing, and by how much it was moved.
    ADD COLUMN timing      text CHECK (timing IN ('right', 'moved', 'unsure', 'other_cut')),
    ADD COLUMN timing_note text;

ALTER TABLE subtitle_wants
    ADD COLUMN subtitle_id bigint REFERENCES library_subtitles (id),
    -- The score of the one taken, when that was, and whether the owner chose it.
    ADD COLUMN score       integer,
    ADD COLUMN taken_at    timestamptz,
    ADD COLUMN by_hand     boolean NOT NULL DEFAULT false,
    -- The act of a better one on its way.
    ADD COLUMN better_act  bigint REFERENCES acts (id),
    -- A Whisper service is not asked again before then.
    ADD COLUMN make_at     timestamptz;
UPDATE subtitle_wants w SET subtitle_id=d.subtitle_id, score=s.score, taken_at=d.asked_at,
    by_hand=NOT d.scheduled
FROM subtitle_downloads d JOIN library_subtitles s ON s.id=d.subtitle_id
WHERE w.act_id=d.act_id AND NOT w.missing;

-- A subtitle on its way into the library: one that came and waits for its timing, or one a Whisper
-- service writes down part by part. It is kept here, so a new start loses neither the download nor
-- the parts done.
CREATE TABLE subtitle_work (
    act_id      bigint PRIMARY KEY REFERENCES acts (id),
    task        text NOT NULL CHECK (task IN ('time', 'make')),
    library_id  text NOT NULL REFERENCES defined_libraries (id),
    video_id    bigint NOT NULL,
    bytes       bigint NOT NULL,
    language    text NOT NULL,
    scheduled   boolean NOT NULL,
    -- Of one that came: its record and its text.
    found       jsonb,
    content     bytea,
    -- Of one that is made: into English where another language is spoken, the language spoken once
    -- that is known, and the text of each part done.
    translate   boolean NOT NULL DEFAULT false,
    spoken      text,
    parts       jsonb NOT NULL DEFAULT '[]',
    -- The parts there are, once known.
    total       integer,
    tries       integer NOT NULL DEFAULT 0,
    created_at  timestamptz NOT NULL DEFAULT now(),
    next_at     timestamptz NOT NULL DEFAULT now(),
    done_at     timestamptz,
    subtitle_id bigint REFERENCES library_subtitles (id),
    error       text,
    CHECK (task <> 'time' OR found IS NOT NULL)
);
CREATE INDEX subtitle_work_due ON subtitle_work (next_at) WHERE done_at IS NULL;
CREATE INDEX subtitle_work_made ON subtitle_work (library_id, created_at DESC) WHERE task = 'make';

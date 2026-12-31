-- The owner's AI service translates a subtitle nobody offers from another one of its video (#673).
ALTER TABLE subtitle_schedules ADD COLUMN ai boolean NOT NULL DEFAULT false;

-- The AI service is not asked again before then.
ALTER TABLE subtitle_wants ADD COLUMN translate_at timestamptz;

ALTER TABLE library_subtitles DROP CONSTRAINT library_subtitles_source_check;
ALTER TABLE library_subtitles ADD CONSTRAINT library_subtitles_source_check
    CHECK (source IN ('download', 'opensubtitles', 'whisper', 'ai'));

-- Of one that is translated: `content` is the text it is made from, `spoken` its language, and each
-- of the `parts` the translations of some lines.
ALTER TABLE subtitle_work DROP CONSTRAINT subtitle_work_task_check;
ALTER TABLE subtitle_work ADD CONSTRAINT subtitle_work_task_check
    CHECK (task IN ('time', 'make', 'translate'));
DROP INDEX subtitle_work_made;
CREATE INDEX subtitle_work_made ON subtitle_work (library_id, created_at DESC) WHERE task <> 'time';

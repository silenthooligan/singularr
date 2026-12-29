BEGIN;
LOCK TABLE _sqlx_migrations, library_subtitles, subtitle_schedules, subtitle_videos, subtitle_wants, subtitle_work IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=134 AND success AND description='subtitle timing';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>134 OR (version<>134 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0134 must be the last applied migration';
    END IF;
    IF EXISTS (SELECT FROM library_subtitles WHERE source='whisper') THEN
        RAISE EXCEPTION 'Subtitles made from the sound are recorded: remove them first';
    END IF;
    IF EXISTS (SELECT FROM subtitle_work WHERE done_at IS NULL) THEN
        RAISE EXCEPTION 'Subtitles are on their way: turn the search off and wait for them first';
    END IF;
END $$;
DROP TABLE public.subtitle_work;
ALTER TABLE public.subtitle_wants DROP COLUMN subtitle_id, DROP COLUMN score, DROP COLUMN taken_at, DROP COLUMN by_hand, DROP COLUMN better_act, DROP COLUMN make_at;
ALTER TABLE public.library_subtitles DROP COLUMN timing, DROP COLUMN timing_note;
ALTER TABLE public.library_subtitles DROP CONSTRAINT library_subtitles_source_check;
ALTER TABLE public.library_subtitles ADD CONSTRAINT library_subtitles_source_check CHECK (source IN ('download', 'opensubtitles'));
ALTER TABLE public.subtitle_videos DROP COLUMN spoken;
ALTER TABLE public.subtitle_schedules DROP COLUMN timing, DROP COLUMN whisper, DROP COLUMN upgrade_days;
DELETE FROM _sqlx_migrations WHERE version=134;
COMMIT;

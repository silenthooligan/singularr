BEGIN;
LOCK TABLE _sqlx_migrations, library_subtitles, subtitle_schedules, subtitle_wants, subtitle_work IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=137 AND success AND description='ai subtitles';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>137 OR (version<>137 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0137 must be the last applied migration';
    END IF;
    IF EXISTS (SELECT FROM library_subtitles WHERE source='ai') THEN
        RAISE EXCEPTION 'Translated subtitles are recorded: remove them first';
    END IF;
    IF EXISTS (SELECT FROM subtitle_work WHERE task='translate' AND done_at IS NULL) THEN
        RAISE EXCEPTION 'Subtitles are being translated: turn it off and wait for them first';
    END IF;
END $$;
DELETE FROM subtitle_work WHERE task='translate';
DROP INDEX public.subtitle_work_made;
CREATE INDEX subtitle_work_made ON public.subtitle_work (library_id, created_at DESC) WHERE task = 'make';
ALTER TABLE public.subtitle_work DROP CONSTRAINT subtitle_work_task_check;
ALTER TABLE public.subtitle_work ADD CONSTRAINT subtitle_work_task_check CHECK (task IN ('time', 'make'));
ALTER TABLE public.library_subtitles DROP CONSTRAINT library_subtitles_source_check;
ALTER TABLE public.library_subtitles ADD CONSTRAINT library_subtitles_source_check CHECK (source IN ('download', 'opensubtitles', 'whisper'));
ALTER TABLE public.subtitle_wants DROP COLUMN translate_at;
ALTER TABLE public.subtitle_schedules DROP COLUMN ai;
DELETE FROM _sqlx_migrations WHERE version=137;
COMMIT;

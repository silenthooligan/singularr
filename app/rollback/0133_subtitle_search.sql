BEGIN;
LOCK TABLE _sqlx_migrations, library_subtitles, subtitle_schedules, subtitle_videos, subtitle_wants, subtitle_refusals, subtitle_downloads, subtitle_provider IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=133 AND success AND description='subtitle search';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>133 OR (version<>133 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0133 must be the last applied migration';
    END IF;
    IF EXISTS (SELECT FROM library_subtitles WHERE source<>'download') THEN
        RAISE EXCEPTION 'Subtitles from a provider are recorded: remove them first';
    END IF;
END $$;
DROP TABLE public.subtitle_downloads, public.subtitle_refusals, public.subtitle_wants, public.subtitle_videos, public.subtitle_schedules, public.subtitle_provider;
ALTER TABLE public.library_subtitles DROP COLUMN file_id, DROP COLUMN score;
ALTER TABLE public.library_subtitles DROP CONSTRAINT library_subtitles_source_check;
ALTER TABLE public.library_subtitles ADD CONSTRAINT library_subtitles_source_check CHECK (source IN ('download'));
DELETE FROM _sqlx_migrations WHERE version=133;
COMMIT;

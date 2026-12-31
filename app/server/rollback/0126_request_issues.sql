BEGIN;
LOCK TABLE _sqlx_migrations, request_issues IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=126 AND success AND description='request issues';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>126 OR (version<>126 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0126 must be the last applied migration';
    END IF;
    IF EXISTS (SELECT FROM request_issues) THEN
        RAISE EXCEPTION 'Restore the backup taken before issues were reported';
    END IF;
END $$;
ALTER TABLE public.request_updates DROP CONSTRAINT request_updates_stage_check;
ALTER TABLE public.request_updates ADD CONSTRAINT request_updates_stage_check CHECK (stage IN
    ('created','approved','scopeChanged','declined','withdrawn','reopened','downloading',
    'importing','available','unavailable','failed'));
DROP TRIGGER issue_from_session ON request_issues;
DROP FUNCTION public.accept_request_issue();
DROP VIEW public.face_request_issues;
DROP TABLE public.request_issues;
DELETE FROM _sqlx_migrations WHERE version=126;
COMMIT;

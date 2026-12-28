-- Stop the services and back up the database before reverting this migration.
BEGIN;
LOCK TABLE _sqlx_migrations, request_recipients, request_updates IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 122 AND success AND description = 'request updates';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0122 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 122 OR (version <> 122 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0122';
    END IF;
    IF EXISTS (SELECT FROM request_recipients) OR EXISTS (
            SELECT FROM request_updates WHERE attempted_at IS NOT NULL OR mail_state='pending') THEN
        RAISE EXCEPTION 'Request email has been configured or attempted. Restore a verified backup.';
    END IF;
END $$;
DROP TRIGGER request_updates_from_event ON public.events;
DROP FUNCTION public.record_request_update();
DROP TABLE public.request_mail_choices;
DROP FUNCTION public.choose_request_mail();
DROP VIEW public.face_request_mail, public.face_request_updates;
DROP VIEW public.request_current_recipients, public.request_update_details;
DROP TABLE public.request_recipients, public.request_updates;
DELETE FROM _sqlx_migrations WHERE version=122;
COMMIT;

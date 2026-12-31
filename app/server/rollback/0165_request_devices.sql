-- The version before sends nothing to a viewer's device. The devices go: each person turns
-- theirs on again after the next upgrade.
BEGIN;
LOCK TABLE _sqlx_migrations, request_updates, request_devices IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 165 AND success AND description = 'request devices';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0165 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 165 OR (version <> 165 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0165';
    END IF;
END $$;
DROP TRIGGER request_notices_from_update ON public.request_updates;
DROP FUNCTION public.queue_request_notices();
DROP TABLE public.request_device_choices;
DROP FUNCTION public.choose_request_device();
DROP VIEW public.face_request_devices, public.face_push_key;
DROP VIEW public.request_current_devices;
DROP TABLE public.request_device_notices;
DROP TABLE public.request_devices;
DROP FUNCTION public.request_update_told(text,text);
DELETE FROM _sqlx_migrations WHERE version = 165;
COMMIT;

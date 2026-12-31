-- The version before sends no email to the people who request unless each one was invited, and
-- tells a device the five kinds of update it always did. The rules, the owner's template and the
-- sealed addresses go: an address comes again with the next sign-in after the next upgrade.
BEGIN;
LOCK TABLE _sqlx_migrations, request_updates, request_addresses IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 168 AND success AND description = 'request letters';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0168 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 168 OR (version <> 168 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0168';
    END IF;
END $$;
CREATE OR REPLACE FUNCTION public.queue_request_notices() RETURNS trigger
    LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF public.request_update_told(NEW.stage,NEW.decision) THEN
        INSERT INTO public.request_device_notices(device_id,update_id)
        SELECT d.id,NEW.id FROM public.request_current_devices d
        JOIN public.request_intents i ON i.id=NEW.intent_id AND i.seerr_user_id IS NULL
            AND i.plex_account_id=d.plex_account_id AND i.viewer_generation=d.generation
            AND i.portal_revision=d.portal_revision
        ON CONFLICT (device_id,update_id) DO NOTHING;
    END IF;
    RETURN NULL;
END $$;
CREATE OR REPLACE VIEW public.request_update_details AS
SELECT u.id,u.event_id,u.intent_id,u.stage,u.happened_at,u.mail_state,u.attempts,u.attempted_at,
       i.kind,i.tmdb_id,i.title,i.is_4k,i.episode_number,i.seasons,
       ARRAY(SELECT v::int FROM jsonb_array_elements_text(
           CASE WHEN jsonb_typeof(i.outcome #> '{gate,approved}')='array'
           THEN i.outcome #> '{gate,approved}' ELSE '[]'::jsonb END) v
           WHERE v ~ '^[0-9]{1,6}$') AS kept,
       u.decision
FROM public.request_updates u JOIN public.request_intents i ON i.id=u.intent_id;
DROP TABLE public.request_letter_choices;
DROP FUNCTION public.choose_request_letters();
DROP VIEW public.face_request_letters;
DROP TABLE public.request_letters;
DROP VIEW public.request_current_addresses;
DROP TABLE public.request_addresses;
DROP VIEW public.request_letter_server;
DROP TABLE public.request_letter_settings;
DROP FUNCTION public.request_update_kind(text,text);
DROP FUNCTION public.request_kind_is_ready(text);
DELETE FROM _sqlx_migrations WHERE version = 168;
COMMIT;

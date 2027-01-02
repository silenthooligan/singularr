-- Stop the services and back up the database before reverting this migration.
BEGIN;
LOCK TABLE _sqlx_migrations, seerr_transfer_history, request_intents IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 171 AND success AND description = 'seerr open requests';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0171 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 171 OR (version <> 171 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0171';
    END IF;
END $$;
-- The requests that went on stay Singularr's own. Only the note of where each came from goes.
DROP TRIGGER request_intents_from_session ON public.request_intents;
CREATE TRIGGER request_intents_from_session BEFORE INSERT ON public.request_intents
    FOR EACH ROW EXECUTE FUNCTION public.request_intents_from_session();
ALTER TABLE public.seerr_transfer_history DROP COLUMN intent_id;
DELETE FROM _sqlx_migrations WHERE version=171;
COMMIT;

-- Stop the services and back up the database before reverting this migration.
BEGIN;
LOCK TABLE _sqlx_migrations, request_approval_current, request_approval_versions, request_intents IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version = 120 AND success AND description = 'request approvals';
    IF applied IS NULL THEN
        RAISE EXCEPTION 'Migration 0120 is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 120 OR (version <> 120 AND installed_on >= applied)) THEN
        RAISE EXCEPTION 'Another migration was applied after 0120';
    END IF;
END $$;
-- Return to manual review for any pending automatic decisions before older code starts.
DO $$
BEGIN
    IF EXISTS (SELECT FROM request_approval_current c JOIN request_approval_versions v USING(revision)
               WHERE v.enabled) OR EXISTS (
        SELECT FROM request_intents i
        WHERE i.state='new' AND i.seerr_user_id IS NULL AND (
            i.portal_revision IS DISTINCT FROM (SELECT revision FROM request_portal_policy)
            OR EXISTS (SELECT FROM request_approval_versions v
                       WHERE v.enabled AND v.revision>=i.approval_revision))
    ) THEN
        RAISE EXCEPTION 'Disable approval rules and finish processing queued requests before downgrading';
    END IF;
END $$;
UPDATE request_intents i SET outcome=outcome-'auto_approve'
WHERE i.seerr_user_id IS NULL AND i.outcome ? 'auto_approve'
    AND NOT EXISTS (SELECT FROM native_requests n WHERE n.intent_id=i.id)
    AND NOT EXISTS (SELECT FROM request_automatic_intents a WHERE a.id=i.id);
-- Older clients cannot redact the new decision fields. Keep the actual scope and
-- verdict but remove assignments, usage, detailed reasons and pending auto authority.
UPDATE public.request_intents
   SET outcome = jsonb_set(outcome - 'policy' - 'policy_revision' - 'auto_approve' - 'stage',
       '{gate}', (outcome->'gate') - 'held' - 'limit' - 'reason')
 WHERE outcome ? 'policy_revision';
DROP VIEW public.request_automatic_intents;
DROP TRIGGER request_intents_bind_approvals ON public.request_intents;
DROP FUNCTION public.bind_request_approvals();
ALTER TABLE public.request_intents DROP COLUMN approval_revision, DROP COLUMN portal_revision;
DROP TABLE public.request_approval_current, public.request_approval_versions;
DELETE FROM _sqlx_migrations WHERE version = 120;
COMMIT;

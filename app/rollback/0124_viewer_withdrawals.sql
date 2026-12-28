-- Stop both services and back up first. Settled withdrawals retain the
-- terminal decision and journal event on an older build.
BEGIN;
LOCK TABLE _sqlx_migrations, request_intents, request_withdrawals IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=124 AND success AND description='viewer withdrawals';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>124 OR (version<>124 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0124 must be the last applied migration';
    END IF;
    -- Older workers would approve an unprocessed preference and cannot
    -- decode a saved editionReview reason. Never silently erase either.
    IF EXISTS (SELECT FROM request_intents WHERE preferred_edition IS NOT NULL
             OR (outcome #> '{policy,reasons}') ? 'editionReview') THEN
        RAISE EXCEPTION 'Restore the backup taken before edition preferences were used';
    END IF;
    IF EXISTS (SELECT FROM request_withdrawals WHERE settled_at IS NULL) THEN
        RAISE EXCEPTION 'Settle pending withdrawals before downgrading';
    END IF;
END $$;
DROP TRIGGER withdrawal_from_session ON request_withdrawals;
DROP FUNCTION public.accept_request_withdrawal();
DROP VIEW public.face_request_decisions;
DROP TABLE public.request_withdrawals;
ALTER TABLE public.request_intents DROP COLUMN preferred_edition;
DELETE FROM _sqlx_migrations WHERE version=124;
COMMIT;

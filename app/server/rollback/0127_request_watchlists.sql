BEGIN;
LOCK TABLE _sqlx_migrations, request_watchlists IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=127 AND success AND description='request watchlists';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>127 OR (version<>127 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0127 must be the last applied migration';
    END IF;
END $$;
DROP TRIGGER watchlist_from_session ON request_watchlist_choices;
DROP FUNCTION public.accept_watchlist_choice();
DROP VIEW public.face_watchlist;
DROP TABLE public.request_watchlist_choices;
DROP TABLE public.request_watchlists;
DROP TABLE public.request_inventory_checks;
DELETE FROM _sqlx_migrations WHERE version=127;
COMMIT;

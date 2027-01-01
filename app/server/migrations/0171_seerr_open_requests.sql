-- Requests Seerr had not filled can go on as Singularr's own once it takes new requests: each keeps
-- the intent made for it, so a repeated ask makes none twice and a rollback finds them again.
ALTER TABLE public.seerr_transfer_history
    ADD COLUMN intent_id bigint UNIQUE REFERENCES public.request_intents(id);

-- A request still belongs to the signed-in viewer, whatever the insert says. The one exception is
-- the owner's process moving Seerr's requests over: the setting alone opens nothing, since the
-- request site's role has no right on the transfer's own table.
DROP TRIGGER request_intents_from_session ON public.request_intents;
CREATE TRIGGER request_intents_from_session BEFORE INSERT ON public.request_intents
    FOR EACH ROW WHEN (current_setting('singularr.seerr_transfer', true) IS DISTINCT FROM 'open'
        OR NOT has_table_privilege('public.seerr_transfer_history', 'UPDATE'))
    EXECUTE FUNCTION public.request_intents_from_session();

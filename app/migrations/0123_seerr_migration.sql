-- A transfer records policy and historical facts only. It can never create
-- portal grants, connected submissions, native intents, notifications or jobs.
CREATE TABLE public.seerr_transfers (
    id bigserial PRIMARY KEY,
    preview_hash text NOT NULL UNIQUE,
    export_hash text NOT NULL,
    previous_revision bigint NOT NULL REFERENCES public.request_approval_versions(revision),
    applied_revision bigint NOT NULL UNIQUE REFERENCES public.request_approval_versions(revision),
    last_revision bigint NOT NULL REFERENCES public.request_approval_versions(revision),
    reverted_revision bigint REFERENCES public.request_approval_versions(revision),
    portal_revision bigint NOT NULL,
    applied_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    reverted_at timestamptz,
    kept_policy boolean NOT NULL DEFAULT false,
    plan jsonb NOT NULL,
    CHECK ((reverted_revision IS NULL)=(reverted_at IS NULL))
);
CREATE UNIQUE INDEX one_current_seerr_transfer ON public.seerr_transfers ((true)) WHERE reverted_revision IS NULL;
REVOKE ALL ON TABLE seerr_transfers FROM PUBLIC;

-- Frozen at the last authorized sync. A Seerr request number is scoped to
-- its site. No title, display name, mail address or arbitrary source JSON.
CREATE TABLE public.seerr_transfer_history (
    transfer_id bigint NOT NULL REFERENCES public.seerr_transfers(id),
    request_id bigint NOT NULL,
    plex_account_id bigint NOT NULL,
    seerr_user_id bigint NOT NULL,
    kind text NOT NULL CHECK (kind IN ('movie','show')),
    tmdb_id bigint NOT NULL,
    is_4k boolean NOT NULL,
    seasons integer[] NOT NULL,
    requested_at timestamptz NOT NULL,
    status text NOT NULL,
    released_revision bigint REFERENCES public.request_approval_versions(revision),
    PRIMARY KEY (transfer_id,request_id)
);
CREATE INDEX seerr_transfer_media ON public.seerr_transfer_history(kind,tmdb_id,is_4k);
CREATE INDEX seerr_transfer_owner ON public.seerr_transfer_history(plex_account_id,kind,requested_at);
REVOKE ALL ON TABLE seerr_transfer_history FROM PUBLIC;

-- A queued receipt uses the policy revision active at submission, including
-- after a rollback. Older receipts cannot start consuming a later import.
CREATE VIEW public.seerr_transfer_reservations AS
SELECT h.*, t.applied_revision,t.reverted_revision
FROM public.seerr_transfer_history h JOIN public.seerr_transfers t ON t.id=h.transfer_id
WHERE h.status IN ('approved','pending','processing','available');
REVOKE ALL ON TABLE seerr_transfer_reservations FROM PUBLIC;

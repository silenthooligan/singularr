-- The database role of Singularr Requests, the viewer portal (SINGULARR_FACE=requests).
--
-- Run connected to the `singularr` database as a role that may create roles and grant on its
-- objects (postgres, or the database owner), after the full Singularr process has started once
-- and applied its migrations, and again after every upgrade while the full process does not hold
-- the portal's password (SINGULARR_REQUESTS_DB_PASSWORD; with it, each start of the full process
-- runs this file itself):
--
--   psql -v ON_ERROR_STOP=1 -d singularr -f deploy/requests-role.sql
--
-- Then give the role its password, outside this file and outside git:
--
--   ALTER ROLE singularr_requests PASSWORD '...';
--
-- and put the login in SINGULARR_REQUESTS_DATABASE_URL. Running the file again is safe.
--
-- What the role can do, and nothing else:
--   SELECT on the face's read models, the `face_*` views: the signed-in session, the sign-in
--          check for one Plex account, per title only a state (available, processing,
--          requested), the seasons of a show with a state each, the episodes held, the
--          discover lists, the publishers' ratings, the request rules, and the signed-in
--          person's own requests.
--   INSERT into request_intents (kind, TMDB id, seasons, title, year, episode: who it is for
--          comes from the session, by a trigger) and request_sessions (a new sign-in, for a
--          Plex account admitted by the owner or inherited from Seerr, checked by a trigger;
--          with the hash of the sign-in's client identifier, so one sign-in starts one session).
--   EXECUTE end_face_session(): sign-out ends the session of the cookie's token, when there is
--          one. The role inserts no end marker itself.
-- It reads no table: not copies, api_keys, events, requests (with requested_by), seerr_users,
-- request_sessions, the music tables or the home movies tables. It takes no advisory lock,
-- makes no temporary table, no large object and no table in this database (the last block below).
-- The portal's start and /readyz check every one of these grants: a role whose grants are
-- behind this version is not ready.

DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'singularr_requests') THEN
        CREATE ROLE singularr_requests LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT
            NOREPLICATION NOBYPASSRLS CONNECTION LIMIT 10;
    END IF;
END $$;

-- Start from nothing, then grant.
REVOKE ALL ON ALL TABLES IN SCHEMA public FROM singularr_requests;
REVOKE ALL ON ALL SEQUENCES IN SCHEMA public FROM singularr_requests;
DO $$
BEGIN
    EXECUTE format('GRANT CONNECT ON DATABASE %I TO singularr_requests', current_database());
END $$;
GRANT USAGE ON SCHEMA public TO singularr_requests;

GRANT SELECT ON face_session, face_account, face_availability, face_seasons, face_episodes, face_discover, face_rating_sources,
    face_rules, face_my_requests, face_request_targets, face_target_parts, face_plex_enrollment, face_request_mail, face_request_updates, face_request_decisions, face_request_issues, face_watchlist, face_request_devices, face_push_key, face_request_letters TO singularr_requests;
GRANT INSERT (revision, command, items) ON request_watchlist_choices TO singularr_requests;
GRANT USAGE ON SEQUENCE request_watchlist_choices_id_seq TO singularr_requests;
GRANT INSERT (intent_id, category) ON request_issues TO singularr_requests;
GRANT USAGE ON SEQUENCE request_issues_id_seq TO singularr_requests;
GRANT INSERT (intent_id) ON request_withdrawals TO singularr_requests;
GRANT USAGE ON SEQUENCE request_withdrawals_id_seq TO singularr_requests;

GRANT INSERT (action, device, name, endpoint, p256dh, auth, origin) ON request_device_choices TO singularr_requests;
GRANT USAGE ON SEQUENCE request_device_choices_id_seq TO singularr_requests;
GRANT INSERT (action, sealed, shown, origin, decisions, ready) ON request_letter_choices TO singularr_requests;
GRANT USAGE ON SEQUENCE request_letter_choices_id_seq TO singularr_requests;
GRANT INSERT (recipient, proof, decisions, availability) ON request_mail_choices TO singularr_requests;
GRANT USAGE ON SEQUENCE request_mail_choices_id_seq TO singularr_requests;
GRANT INSERT (kind, tmdb_id, seasons, title, year, episode_number, episode_tmdb_id, episode_tvdb_id) ON request_intents TO singularr_requests;
GRANT USAGE ON SEQUENCE request_intents_id_seq TO singularr_requests;
GRANT INSERT (token_sha256, plex_account_id, expires_at, sign_in_sha256) ON request_sessions TO singularr_requests;
GRANT USAGE ON SEQUENCE request_sessions_id_seq TO singularr_requests;
GRANT EXECUTE ON FUNCTION end_face_session() TO singularr_requests;

-- What PostgreSQL gives every login of a database (PUBLIC) and the portal's login must not have
-- in this one: the advisory lock functions (the owner serializes its journal, its migrations
-- and its jobs on advisory locks), temporary tables, new large objects, and on a database made
-- before PostgreSQL 15 new tables in the schema public. They are taken from PUBLIC in this
-- database and given to the owner, the login that applied the migrations (the owner of
-- _sqlx_migrations), which keeps all it had. Every other login of this database loses them too;
-- the other databases of the server keep theirs. Taking a function's grant needs a superuser
-- (pg_catalog is the bootstrap superuser's), temporary tables need the database's owner and the
-- schema's grant its owner (the database's owner since PostgreSQL 15): a login with none of
-- these changes nothing here, and deploy/requests-role.sql run as a superuser (postgres) does
-- it. NOTIFY has no grant in PostgreSQL and stays.
DO $$
DECLARE
    owner text := (SELECT pg_get_userbyid(c.relowner) FROM pg_class c
                   WHERE c.oid = '_sqlx_migrations'::regclass);
    f regprocedure;
BEGIN
    IF (SELECT rolsuper FROM pg_roles WHERE rolname = current_user) THEN
        FOR f IN
            SELECT p.oid::regprocedure FROM pg_proc p
            WHERE p.pronamespace = 'pg_catalog'::regnamespace
              AND (p.proname ~ '^pg_(try_)?advisory_'
                   OR p.proname IN ('lo_creat', 'lo_create', 'lo_from_bytea'))
        LOOP
            EXECUTE format('REVOKE EXECUTE ON FUNCTION %s FROM PUBLIC', f);
            EXECUTE format('GRANT EXECUTE ON FUNCTION %s TO %I', f, owner);
        END LOOP;
    END IF;
    IF pg_has_role(current_user,
                   (SELECT d.datdba FROM pg_database d WHERE d.datname = current_database()),
                   'USAGE') THEN
        EXECUTE format('REVOKE TEMPORARY ON DATABASE %I FROM PUBLIC', current_database());
        EXECUTE format('GRANT TEMPORARY ON DATABASE %I TO %I', current_database(), owner);
    END IF;
    IF pg_has_role(current_user,
                   (SELECT n.nspowner FROM pg_namespace n WHERE n.nspname = 'public'),
                   'USAGE') THEN
        EXECUTE format('GRANT CREATE ON SCHEMA public TO %I', owner);
        REVOKE CREATE ON SCHEMA public FROM PUBLIC;
    END IF;
END $$;

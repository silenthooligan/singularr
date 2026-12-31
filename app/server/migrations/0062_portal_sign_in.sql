-- Singularr Requests' sign-in and sign-out, and what its database login may do here
-- (deploy/requests-role.sql gives the portal's role its grants on what this migration makes).

-- One Plex sign-in starts one session. A session names the sign-in it came from by the SHA-256
-- of that sign-in's own client identifier: a second session from the same sign-in is refused.
-- Sessions from before this migration name none and stay as they are.
ALTER TABLE public.request_sessions ADD COLUMN sign_in_sha256 text
    CHECK (sign_in_sha256 ~ '^[0-9a-f]{64}$');
CREATE UNIQUE INDEX request_sessions_sign_in ON public.request_sessions (sign_in_sha256)
    WHERE sign_in_sha256 IS NOT NULL;

-- Sign-out ends the session of the transaction's token (`marquee.session_token`, as the views
-- read it), and only one that exists and has not expired: a cookie of no session writes nothing.
-- True when a session was ended now.
CREATE FUNCTION public.end_face_session() RETURNS boolean
    LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    INSERT INTO public.request_session_ends (token_sha256)
    SELECT s.token_sha256 FROM public.request_sessions s
    WHERE s.token_sha256 = public.face_token_sha256() AND s.expires_at > clock_timestamp()
    ON CONFLICT DO NOTHING;
    RETURN FOUND;
END $$;
REVOKE ALL ON FUNCTION public.end_face_session() FROM PUBLIC;

-- No login but the owner inserts end markers itself any more. A role the role script of an
-- earlier version gave that insert loses it here; the script now gives the function instead.
DO $$
DECLARE
    r regrole;
BEGIN
    FOR r IN
        SELECT DISTINCT a.grantee::regrole
        FROM pg_class c
        CROSS JOIN LATERAL aclexplode(c.relacl) a
        WHERE c.oid = 'public.request_session_ends'::regclass
          AND a.privilege_type = 'INSERT' AND a.grantee NOT IN (0, c.relowner)
        UNION
        SELECT DISTINCT a.grantee::regrole
        FROM pg_attribute att
        JOIN pg_class c ON c.oid = att.attrelid
        CROSS JOIN LATERAL aclexplode(att.attacl) a
        WHERE att.attrelid = 'public.request_session_ends'::regclass
          AND a.privilege_type = 'INSERT' AND a.grantee NOT IN (0, c.relowner)
    LOOP
        EXECUTE format('REVOKE INSERT ON public.request_session_ends FROM %s', r);
    END LOOP;
END $$;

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

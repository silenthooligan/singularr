-- The earlier version has no built-in sign-in: its tables go, with every session and code.
BEGIN;
LOCK TABLE _sqlx_migrations IN ACCESS EXCLUSIVE MODE;
DO $$ BEGIN
    IF (SELECT max(version) FROM _sqlx_migrations) IS DISTINCT FROM 77
        OR NOT EXISTS (SELECT FROM _sqlx_migrations WHERE version=77 AND success AND description='owner sign in') THEN
        RAISE EXCEPTION 'Expected migration 77 to be the latest applied migration';
    END IF;
END $$;
DROP TABLE owner_codes, owner_devices, owner_recovery_codes, owner_sessions, owner_account;
DELETE FROM _sqlx_migrations WHERE version=77;
COMMIT;

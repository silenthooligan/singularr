-- Down script of 0096 (owner second factor sealed): the schema as the migrations before it left
-- it. Stop Singularr first, then run this file as the migration owner, the owner of the
-- database's tables (`-U singularr` on a standard installation):
--
--   psql -v ON_ERROR_STOP=1 -U singularr -f server/rollback/0096_owner_second_factor_sealed.sql
--
-- It holds its own BEGIN and COMMIT: however it is run, it changes nothing unless every
-- statement succeeds. It refuses, and changes nothing, unless 96 is the last migration applied
-- (by number and by the time it was applied), and while the account holds a sealed key: the
-- version before cannot open it. Turn the second factor off first (or reset the password,
-- which turns it off), then run this script, then turn it on again with the version before.
BEGIN;
LOCK TABLE _sqlx_migrations, owner_account IN ACCESS EXCLUSIVE MODE;

DO $$
DECLARE
    v_installed timestamptz;
BEGIN
    SELECT installed_on INTO v_installed FROM _sqlx_migrations
    WHERE version = 96 AND success AND description = 'owner second factor sealed';
    IF v_installed IS NULL THEN
        RAISE EXCEPTION 'the down script of 0096 refuses: migration 96 (owner second factor sealed) is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 96 OR (version <> 96 AND installed_on >= v_installed)) THEN
        RAISE EXCEPTION 'the down script of 0096 refuses: a migration was applied after 96';
    END IF;
    IF EXISTS (SELECT FROM owner_account
               WHERE totp_key_sealed IS NOT NULL OR totp_pending_sealed IS NOT NULL) THEN
        RAISE EXCEPTION 'the down script of 0096 refuses: the owner account holds a sealed authenticator key; turn the second factor off first';
    END IF;
END $$;

ALTER TABLE owner_account DROP COLUMN totp_key_sealed, DROP COLUMN totp_pending_sealed;

DELETE FROM _sqlx_migrations WHERE version = 96;
COMMIT;

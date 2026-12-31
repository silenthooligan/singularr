-- The owner's authenticator key stored sealed with the connection key (GitHub #285), as the
-- other sealed values are: the key while the second factor is on, and while it is being set up.
-- The columns of 0077 that held it are emptied by the start, which seals what they hold in the
-- same transaction that writes the sealed value; from then on only these are written. A backup
-- check opens these values as it opens the others.
ALTER TABLE owner_account
    ADD COLUMN totp_key_sealed bytea,
    ADD COLUMN totp_pending_sealed bytea;

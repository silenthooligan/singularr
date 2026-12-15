-- The owner's built-in sign-in (#67): the account, its sessions, recovery codes, known devices
-- and the one setup code and reset code. Tokens and codes are stored as their SHA-256 alone;
-- the password as an Argon2id PHC string. The authenticator key is read to check a code, so it
-- is stored as it is. The portal's role is granted none of these tables.
CREATE TABLE owner_account (
    id smallint PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    email text NOT NULL CHECK (length(email) BETWEEN 3 AND 254),
    password_hash text NOT NULL,
    password_changed_at timestamptz NOT NULL,
    -- The authenticator app's key while the second factor is on, and while it is being set up.
    totp_key bytea,
    totp_pending bytea,
    -- The last step whose code was taken: a code works once.
    totp_last_step bigint,
    created_at timestamptz NOT NULL
);

CREATE TABLE owner_sessions (
    id bigserial PRIMARY KEY,
    token_sha256 text NOT NULL UNIQUE,
    csrf_sha256 text NOT NULL,
    started_at timestamptz NOT NULL,
    seen_at timestamptz NOT NULL,
    -- The fixed limit: the session ends then whatever its use.
    ends_at timestamptz NOT NULL,
    browser text NOT NULL DEFAULT '',
    address text NOT NULL DEFAULT ''
);

CREATE TABLE owner_recovery_codes (
    code_sha256 text PRIMARY KEY,
    made_at timestamptz NOT NULL
);

CREATE TABLE owner_devices (
    token_sha256 text PRIMARY KEY,
    made_at timestamptz NOT NULL,
    seen_at timestamptz NOT NULL
);

CREATE TABLE owner_codes (
    kind text PRIMARY KEY CHECK (kind IN ('setup', 'reset')),
    code_sha256 text NOT NULL,
    made_at timestamptz NOT NULL,
    expires_at timestamptz
);

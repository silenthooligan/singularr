-- The backups of this workspace's database made on this host (`singularrd backup`) and the
-- checks of a backup's restore (`singularrd restore-check`). Both describe this host's files:
-- a backup leaves their rows out (backup::RECORDS), and a restored workspace starts with none.

CREATE TABLE backups (
    id bigserial PRIMARY KEY,
    started_at timestamptz NOT NULL,
    finished_at timestamptz NOT NULL DEFAULT now(),
    -- The backup's folder as the command wrote it: `singularr-<UTC time>` in SINGULARR_BACKUP_DIR.
    folder text NOT NULL,
    bytes bigint CHECK (bytes >= 0),
    dump_sha256 text CHECK (dump_sha256 ~ '^[0-9a-f]{64}$'),
    -- The manifest as sealed, without its seal.
    manifest jsonb,
    result text NOT NULL CHECK (result IN ('made', 'failed')),
    error text,
    CHECK ((result = 'made') = (error IS NULL)),
    CHECK (result <> 'made' OR (bytes IS NOT NULL AND dump_sha256 IS NOT NULL AND manifest IS NOT NULL))
);
CREATE INDEX backups_finished ON backups (finished_at DESC);

CREATE TABLE restore_checks (
    id bigserial PRIMARY KEY,
    folder text NOT NULL,
    -- The dump's digest, as the backup's manifest gives it, when the manifest could be read.
    dump_sha256 text CHECK (dump_sha256 ~ '^[0-9a-f]{64}$'),
    started_at timestamptz NOT NULL,
    finished_at timestamptz NOT NULL DEFAULT now(),
    result text NOT NULL CHECK (result IN ('verified', 'failed')),
    -- Why the check failed.
    reason text,
    -- Whether the manifest's seal verified with the connection key in force. A check of a
    -- backup whose seal did not verify (--unverified-source) fails. NULL: the manifest was not
    -- read.
    seal_verified boolean,
    -- What the check read back, by group: [{"group": ..., "tables": ["<table> <rows>", ...]}].
    groups jsonb NOT NULL DEFAULT '[]'::jsonb CHECK (jsonb_typeof(groups) = 'array'),
    CHECK ((result = 'verified') = (reason IS NULL))
);
CREATE INDEX restore_checks_finished ON restore_checks (finished_at DESC);

-- The hold after a restore (#313, backup part B2). A restore asks for it in its last
-- transaction: its `workspace_restored` event carries `"hold": true` with the backup's time and
-- digest. The first start after it writes the hold here (`singularr_platform::hold::take_up`),
-- right after the migrations and before anything runs, so the restore of a backup taken before
-- this migration holds too. While a hold is open nothing is sent outward and every API key is
-- refused, until the owner resumes. A fresh install and an upgrade write none. A resumed hold
-- keeps its row, so a start never writes a second hold for the same restore.
CREATE TABLE workspace_holds (
    id bigserial PRIMARY KEY,
    -- The restore's `workspace_restored` event.
    restored_event bigint NOT NULL UNIQUE,
    set_at timestamptz NOT NULL DEFAULT now(),
    -- The backup the restore loaded: when it was taken, its dump's SHA-256, its folder.
    backup_taken_at timestamptz NOT NULL,
    backup_sha256 text NOT NULL CHECK (backup_sha256 <> ''),
    backup_folder text NOT NULL,
    -- Who resumed, as the journal names them, and when; both empty while it holds.
    resumed_by text CHECK (resumed_by <> ''),
    resumed_at timestamptz,
    CHECK ((resumed_by IS NULL) = (resumed_at IS NULL))
);

-- One open hold at a time.
CREATE UNIQUE INDEX workspace_holds_open ON workspace_holds ((resumed_at IS NULL))
    WHERE resumed_at IS NULL;

-- An import the owner starts for a finished download no grab names, and the owner's own match of an
-- import's files (#654). The columns for who matched and who confirmed are there since 0063.

-- When the client added the download, as listed when the owner started the import: a torrent
-- removed and added again under its hash is another download, and the import holds. A grab's
-- import reads this from its grab (`native_grabs.download_added_at`).
ALTER TABLE native_imports ADD COLUMN download_added_at timestamptz;

-- One open import by hand per download, however often it is asked for.
CREATE UNIQUE INDEX native_imports_by_hand ON native_imports (client, download_id)
    WHERE grab_act_id IS NULL AND closed_at IS NULL;

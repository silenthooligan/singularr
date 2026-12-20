-- A search waiting for its client can be reconsidered on a fresh read.
-- Other waiting rows have hit the daily limit and stay manual.
ALTER TABLE failed_releases ADD COLUMN client_hold boolean NOT NULL DEFAULT false
    CONSTRAINT failed_releases_client_hold CHECK (NOT client_hold OR search = 'waiting');
CREATE INDEX failed_releases_held_client ON failed_releases (client) WHERE client_hold;

-- Old and unread inventories cannot establish that an episode is missing.
-- A positive value belongs to the same pass as this show's listing and files.
ALTER TABLE title_server ADD COLUMN listed_episodes bigint CHECK (listed_episodes > 0);

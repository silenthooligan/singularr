-- A kept original or deleted file is looked at every few hours: when last, and what was wrong with
-- it then. NULL: it can be restored.
ALTER TABLE native_replacements
    ADD COLUMN checked_at timestamptz,
    ADD COLUMN lost       text;
ALTER TABLE native_file_changes
    ADD COLUMN checked_at timestamptz,
    ADD COLUMN lost       text;

-- What stands beside a replaced file goes with it: the subtitles and artwork under an old file's
-- name are kept with the original, and a processed file and what carries its name get the name the
-- library gives it now.
ALTER TABLE native_replacements
    -- When to look at what stands beside it. None: it is settled.
    ADD COLUMN follow_at timestamptz DEFAULT now();
UPDATE native_replacements SET follow_at = NULL WHERE released_at IS NOT NULL;
CREATE INDEX native_replacements_follow ON native_replacements (follow_at) WHERE follow_at IS NOT NULL;
ALTER TABLE native_file_changes
    -- The replacement this change follows.
    ADD COLUMN replacement bigint REFERENCES native_replacements (act_id),
    DROP CONSTRAINT native_file_changes_action_check,
    ADD CONSTRAINT native_file_changes_action_check
        CHECK (action IN ('rename', 'delete', 'move', 'follow')),
    ADD CONSTRAINT native_file_changes_follows
        CHECK ((action = 'follow') = (replacement IS NOT NULL));
CREATE INDEX native_file_changes_follow ON native_file_changes (replacement)
    WHERE replacement IS NOT NULL;

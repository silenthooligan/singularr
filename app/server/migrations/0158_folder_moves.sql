-- A title's folder can move to another folder of its library, as one more change of its files. A
-- move a processing flow asks for has no act until nothing is in its way.
ALTER TABLE native_file_changes
    ALTER COLUMN act_id DROP NOT NULL,
    DROP CONSTRAINT native_file_changes_action_check,
    ADD CONSTRAINT native_file_changes_action_check CHECK (action IN ('rename', 'delete', 'move')),
    ADD CONSTRAINT native_file_changes_asked CHECK (
        act_id IS NOT NULL OR (action = 'move' AND done_at IS NULL)
    );
CREATE INDEX native_file_changes_asked_for ON native_file_changes (asked_at) WHERE act_id IS NULL;

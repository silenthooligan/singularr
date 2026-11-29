-- Remember the accepted request separately from the effective setting: omitting a choice
-- and explicitly saving the current value are distinct submissions.
ALTER TABLE setup_state ADD COLUMN previous_step setup_step, ADD COLUMN previous_management_path text;

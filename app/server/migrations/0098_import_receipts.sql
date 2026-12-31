-- A held import can only be retried against the manager file and title
-- that the rule actually saw. Historical rows have no trustworthy snapshot.
ALTER TABLE processing_rule_log ADD COLUMN import_identity jsonb;
CREATE INDEX processing_rule_log_import_copy ON processing_rule_log (rule_id, copy_id, id DESC)
    WHERE event_id IS NOT NULL;

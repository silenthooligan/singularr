-- A processing rule can work through the files a library already holds: with run_on = 'library'
-- it keeps at most at_once files open at the same time, and starts another when one is done.
ALTER TABLE processing_rules DROP CONSTRAINT processing_rules_run_on_check;
ALTER TABLE processing_rules
    ADD COLUMN at_once integer,
    ADD CONSTRAINT processing_rules_run_on_check
        CHECK (run_on IN ('import', 'request', 'library')),
    ADD CONSTRAINT processing_rules_at_once_check
        CHECK (CASE WHEN run_on = 'library' THEN at_once IS NOT NULL AND at_once BETWEEN 1 AND 40
                    ELSE at_once IS NULL END);

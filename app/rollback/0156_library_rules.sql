BEGIN;
LOCK TABLE _sqlx_migrations, processing_rules, processing_rule_versions, markers IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE
    applied timestamptz;
BEGIN
    SELECT installed_on INTO applied FROM _sqlx_migrations
     WHERE version=156 AND success AND description='library rules';
    IF applied IS NULL OR EXISTS (SELECT FROM _sqlx_migrations
        WHERE version>156 OR (version<>156 AND installed_on>=applied)) THEN
        RAISE EXCEPTION 'Migration 0156 must be the last applied migration';
    END IF;
END $$;
-- The version before knows two moments. A rule on a library stays, switched off, as one that runs
-- when somebody asks.
ALTER TABLE processing_rules DROP CONSTRAINT processing_rules_at_once_check;
ALTER TABLE processing_rules DROP CONSTRAINT processing_rules_run_on_check;
UPDATE processing_rules SET run_on='request', enabled=false WHERE run_on='library';
UPDATE processing_rule_versions
   SET body=(body - 'atOnce') || CASE WHEN body->>'when'='library'
                                      THEN '{"when":"request","enabled":false}'::jsonb ELSE '{}'::jsonb END
 WHERE body ? 'atOnce' OR body->>'when'='library';
ALTER TABLE processing_rules DROP COLUMN at_once;
ALTER TABLE processing_rules ADD CONSTRAINT processing_rules_run_on_check
    CHECK (run_on IN ('import', 'request'));
DELETE FROM markers WHERE scope='processing' AND name LIKE 'library-rule-%';
DELETE FROM _sqlx_migrations WHERE version=156;
COMMIT;

-- Down script of 0085 (processing triggers): the schema as the migrations before it left it. Stop
-- Singularr first, then run this file as the migration owner, the owner of the database's tables
-- (`-U singularr` on a standard installation):
--
--   psql -v ON_ERROR_STOP=1 -U singularr -f server/rollback/0085_processing_triggers.sql
--
-- It holds its own BEGIN and COMMIT: however it is run, it changes nothing unless every
-- statement succeeds. It refuses, and changes nothing, unless 85 is the last migration applied
-- (by number and by the time it was applied). The protections go with their table, and the
-- marker of the tags read goes with them: once the upgrade applies again, the next rules pass
-- reads a manager's protecting tag again and protects its titles. A rule's entry that queued a
-- run becomes `sent`, with the run it names kept: the version before 0085 reads it, and no rule
-- takes that file again. The rules on Singularr's flows (service `singularr`) are switched off:
-- the version before 0085 has no such target.
BEGIN;
LOCK TABLE _sqlx_migrations, processing_rules, processing_rule_log IN ACCESS EXCLUSIVE MODE;

DO $$
DECLARE
    v_installed timestamptz;
BEGIN
    SELECT installed_on INTO v_installed FROM _sqlx_migrations
    WHERE version = 85 AND success AND description = 'processing triggers';
    IF v_installed IS NULL THEN
        RAISE EXCEPTION 'the down script of 0085 refuses: migration 85 (processing triggers) is not applied';
    END IF;
    IF EXISTS (SELECT FROM _sqlx_migrations
               WHERE version > 85 OR (version <> 85 AND installed_on >= v_installed)) THEN
        RAISE EXCEPTION 'the down script of 0085 refuses: a migration was applied after 85';
    END IF;
END $$;

DROP TABLE processing_protections;
DELETE FROM markers WHERE scope = 'processing' AND name = 'protections.tags';

UPDATE processing_rule_log SET outcome = 'sent' WHERE outcome = 'queued';
UPDATE processing_rules SET enabled = false WHERE service = 'singularr' AND enabled;
DROP INDEX processing_rule_log_sent_once;
CREATE UNIQUE INDEX processing_rule_log_sent_once ON processing_rule_log (path)
    WHERE outcome IN ('sending', 'sent');
ALTER TABLE processing_rule_log DROP CONSTRAINT processing_rule_log_outcome_check;
ALTER TABLE processing_rule_log ADD CONSTRAINT processing_rule_log_outcome_check
    CHECK (outcome IN ('shadow', 'held', 'skipped', 'sending', 'sent', 'refused', 'failed'));

DELETE FROM _sqlx_migrations WHERE version = 85;
COMMIT;

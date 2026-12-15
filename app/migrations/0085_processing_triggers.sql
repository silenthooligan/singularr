-- Processing triggers (#254 S11). A processing rule that names one of Singularr's flows (its
-- service `singularr`, its flow the flow's key) queues a run of it: its log's entry is `queued`,
-- with the run in `run_id`. A file is queued or sent once, by any rule. Protected from processing
-- is Singularr's own mark on a title: Process, the rules and every other trigger refuse a title
-- it holds.

-- processing ---------------------------------------------------------------------------------
ALTER TABLE processing_rule_log DROP CONSTRAINT processing_rule_log_outcome_check;
ALTER TABLE processing_rule_log ADD CONSTRAINT processing_rule_log_outcome_check
    CHECK (outcome IN ('shadow', 'held', 'skipped', 'sending', 'sent', 'queued', 'refused', 'failed'));
DROP INDEX processing_rule_log_sent_once;
CREATE UNIQUE INDEX processing_rule_log_sent_once ON processing_rule_log (path)
    WHERE outcome IN ('sending', 'sent', 'queued');

-- A title is kept by its kind and its TMDB id, never by the catalog's row: a protection outlives
-- the row being made again. A cleared protection keeps its row, so that the read of a manager's
-- protecting tag never protects again a title a person cleared.
CREATE TABLE processing_protections (
    kind       text NOT NULL CHECK (kind IN ('movie', 'show')),
    tmdb_id    bigint NOT NULL CHECK (tmdb_id > 0),
    -- Why, as the person wrote it. Data only: it reaches no step and no service.
    reason     text CHECK (char_length(reason) <= 200),
    -- Who set it, as the journal names them (`tag:<name>` for the read of a manager's tag), and
    -- when.
    set_by     text NOT NULL CHECK (set_by <> ''),
    set_at     timestamptz NOT NULL DEFAULT now(),
    -- Who cleared it and when; both empty while it holds.
    cleared_by text CHECK (cleared_by <> ''),
    cleared_at timestamptz,
    PRIMARY KEY (kind, tmdb_id),
    CONSTRAINT processing_protections_cleared CHECK ((cleared_by IS NULL) = (cleared_at IS NULL))
);

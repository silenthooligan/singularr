-- Trial output stays in the run folder. Only a manual native conversion may
-- enter this path. A trial never enters hand-back or the retry that clears output.
ALTER TABLE processing_runs
    ADD COLUMN trial boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT processing_runs_trial CHECK (
        NOT trial OR (
            controller AND class = 'hand'
            AND (plan->'native') IS NOT DISTINCT FROM 'true'::jsonb
            AND (plan #> '{frame,native}') IS NOT DISTINCT FROM 'true'::jsonb
            AND COALESCE(plan #>> '{output,to}', 'check_only') <> 'check_only'
            AND NOT record_first
            AND state IN ('queued', 'staged', 'waiting', 'working', 'verifying',
                          'checked', 'failed', 'refused', 'cancelled', 'not_needed')
        )
    );

-- Verification holds the same source lock as hand-back for a normal run.
DROP INDEX processing_runs_one_open_source;
CREATE UNIQUE INDEX processing_runs_one_open_source ON processing_runs (source_path)
    WHERE controller AND (state IN ('queued', 'staged', 'waiting', 'working', 'handing_back')
                          OR (trial AND state = 'verifying'));

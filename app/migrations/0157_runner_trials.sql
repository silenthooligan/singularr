-- A trial can also be made by the step runner. Its output stays in the run folder like one of
-- Tdarr's own plugins, and never enters hand-back. The owner can say when the files of a closed
-- trial go: until then nothing removes them.
ALTER TABLE processing_runs
    ADD COLUMN files_unwanted_at timestamptz,
    DROP CONSTRAINT processing_runs_trial,
    ADD CONSTRAINT processing_runs_trial CHECK (
        NOT trial OR (
            controller AND class = 'hand'
            AND CASE WHEN (plan->'native') IS NOT DISTINCT FROM 'true'::jsonb
                     THEN (plan #> '{frame,native}') IS NOT DISTINCT FROM 'true'::jsonb
                     ELSE (plan->'runner') IS NOT DISTINCT FROM 'true'::jsonb END
            AND COALESCE(plan #>> '{output,to}', 'check_only') <> 'check_only'
            AND NOT record_first
            AND state IN ('queued', 'staged', 'waiting', 'working', 'verifying',
                          'checked', 'failed', 'refused', 'cancelled', 'not_needed')
        )
    );

-- The processing controller's hand-back (docs/processing-controller.md, section 8, part P5): what
-- a controller run did with its output once Tdarr finished. The identity check's verdict (the
-- title's current file in its manager against the run's source), the output as it was renamed to
-- the planned name, the import act and the file that confirmed it, the profile change after it, a
-- place the manager confirmed, an output kept in `_discard` after a refusal. One document per run,
-- written by the hand-back alone (`processing::handback`).
--
-- The number is the next free one on this branch (main holds 0033).

ALTER TABLE processing_runs ADD COLUMN handback jsonb;

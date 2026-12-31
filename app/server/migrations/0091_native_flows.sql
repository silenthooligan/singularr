-- Flows Tdarr's own plugins make (#254, S3): an apply keeps the Tdarr version and the plugin
-- versions it wrote against, and the flows of its other variants (a flow whose video settings
-- resolve more than one way is written as one Tdarr flow per variant, each with its libraries).
-- A run names the variant whose flow and library it is enqueued in. No grant changes: the
-- columns belong to tables only Singularr reads.
ALTER TABLE processing_flow_applies
    ADD COLUMN tdarr_version text,
    ADD COLUMN plugins jsonb NOT NULL DEFAULT '{}'::jsonb,
    ADD COLUMN more_flows jsonb NOT NULL DEFAULT '[]'::jsonb;
ALTER TABLE processing_runs ADD COLUMN variant text;

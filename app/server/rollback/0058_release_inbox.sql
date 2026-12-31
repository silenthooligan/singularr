DROP TRIGGER release_document_changed ON release_observations;
DROP FUNCTION queue_release_document();
DROP TABLE release_projection, release_projection_check;
DROP TRIGGER release_source_changed ON native_indexers;
DROP FUNCTION reset_release_source();
DROP TABLE release_changes, release_observations, release_cooldowns, release_query_usage, release_collectors;

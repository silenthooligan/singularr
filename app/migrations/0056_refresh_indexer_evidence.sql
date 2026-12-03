-- Earlier versions marked full reads complete before they stored indexer evidence.
-- Let the next ordinary sync revisit those managers' files using its usual concurrency limits.
DELETE FROM markers
WHERE name IN ('files.full_at', 'formats.refreshed_at')
  AND scope IN (SELECT engine FROM copies WHERE indexer_flags IS NULL);

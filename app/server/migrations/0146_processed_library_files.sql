SET LOCAL lock_timeout = '5s';

-- A processed file takes the place of the one it was made from, in a library Singularr manages. Its
-- original is kept and comes back like a replaced one's, and no import brought it.
ALTER TABLE native_replacements ALTER COLUMN import_id DROP NOT NULL;

-- When the processing rules were told of an imported file the media server lists. Those imported
-- before this migration are not told of again.
ALTER TABLE native_import_files ADD COLUMN listed_at timestamptz DEFAULT now();
ALTER TABLE native_import_files ALTER COLUMN listed_at DROP DEFAULT;

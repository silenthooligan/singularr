-- NULL means the manager supplied no usable evidence. An empty array is a reported zero.
ALTER TABLE copies ADD COLUMN indexer_flags text[];
ALTER TABLE manager_file_formats ADD COLUMN indexer_flags text[];

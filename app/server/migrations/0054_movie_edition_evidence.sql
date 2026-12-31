-- Cache the container title against the observed file, including negative reads.
ALTER TABLE copies ADD COLUMN edition_tag text,
                   ADD COLUMN edition_probe_path text,
                   ADD COLUMN edition_probe_mtime bigint;

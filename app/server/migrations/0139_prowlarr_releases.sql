-- The newest releases of an indexer read through the connected indexer manager (Prowlarr). Such a
-- source names the manager and its indexer in place of an address, and holds no key of its own.
ALTER TABLE native_indexers ADD COLUMN connector text;
ALTER TABLE native_indexers ADD COLUMN connector_indexer bigint;
ALTER TABLE native_indexers ADD CONSTRAINT native_indexers_connector_check CHECK (
    (connector IS NULL) = (connector_indexer IS NULL)
    AND (connector IS NULL OR (connector_indexer > 0 AND sealed_key IS NULL)));

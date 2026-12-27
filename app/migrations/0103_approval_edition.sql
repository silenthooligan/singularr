-- The canonical label the owner chose at approval, before the first search.
-- No label keeps the original request for any edition. The portal still
-- reads its status through the existing view.
ALTER TABLE native_requests ADD COLUMN approved_edition text
    CHECK (approved_edition IS NULL OR
           (btrim(approved_edition) <> '' AND library_id IS NOT NULL
            AND episode IS NULL AND cardinality(seasons) = 0));

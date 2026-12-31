-- The Native path's setup has a step for the download client and one for the indexers, after
-- the media server's. The Connected path keeps `integrations`, the managers' step. A value added
-- to an enum is not used in the transaction that adds it.
ALTER TYPE setup_step ADD VALUE IF NOT EXISTS 'downloads' AFTER 'server';
ALTER TYPE setup_step ADD VALUE IF NOT EXISTS 'indexers' AFTER 'downloads';

-- This one-time bootstrap runs before the catalog on a new installation. SQLx also applies
-- missing lower-numbered migrations on upgrade, under the same database migration lock.
CREATE TYPE setup_step AS ENUM ('path', 'server', 'integrations', 'libraries', 'people', 'review', 'complete');

CREATE TABLE setup_state (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    step setup_step NOT NULL
);

INSERT INTO setup_state (step) VALUES (
    CASE WHEN to_regclass('titles') IS NULL THEN 'path'::setup_step ELSE 'complete'::setup_step END
);

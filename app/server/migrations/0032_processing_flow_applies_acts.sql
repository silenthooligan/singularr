-- Apply and Restore (docs/processing-controller.md, sections 7 and 14, part P3). An apply writes a
-- flow version's Tdarr flow and libraries through acts of the outbox: one act per document, a
-- removal for a library of a root the flow no longer serves. The row is written when its acts
-- are enqueued, in their transaction. It is `pending` while they are on their way, `applied` once
-- every one is confirmed (a read found Tdarr holding what was written), `failed` when one fails
-- or is cancelled. A restore writes the last applied documents again and is kept the same way.
--
-- The number is the next free one on this branch. The Guides branch takes 0031 too: the one that
-- merges second takes the next numbers then.

-- processing ---------------------------------------------------------------------------------
ALTER TABLE processing_flow_applies
    ADD COLUMN kind text NOT NULL DEFAULT 'apply' CHECK (kind IN ('apply', 'restore')),
    ADD COLUMN state text NOT NULL DEFAULT 'applied'
        CHECK (state IN ('pending', 'applied', 'failed')),
    -- Every act of the apply, the flow's write first, and the ones confirmed so far.
    ADD COLUMN acts bigint[] NOT NULL DEFAULT '{}',
    ADD COLUMN confirmed bigint[] NOT NULL DEFAULT '{}',
    -- The libraries the apply removed: a root the flow no longer serves.
    ADD COLUMN removed text[] NOT NULL DEFAULT '{}',
    ADD COLUMN settled_at timestamptz;

-- The last apply of each flow that went through, and the one on its way.
CREATE INDEX processing_flow_applies_state ON processing_flow_applies (key, state, applied_at DESC);

-- Why an apply failed: the act that failed, what it did and why (`{act, label, reason}`), or no
-- act when another change of one of its libraries held it (`{label, reason}`).
ALTER TABLE processing_flow_applies ADD COLUMN failure jsonb;

-- A flow removed (section 7): no longer in force, its versions and applies kept. Its libraries
-- are turned off at once, and its documents leave Tdarr once no open run names them. A save of
-- the key brings it back.
ALTER TABLE processing_flows
    ADD COLUMN removed_at timestamptz,
    ADD COLUMN removed_by text;

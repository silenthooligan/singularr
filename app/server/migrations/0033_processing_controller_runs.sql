-- The processing controller's runs (docs/processing-controller.md, sections 8 and 14, part P4). A
-- run of Singularr's own is a row of processing_runs with `controller` set: one file through one
-- flow version, in a queue class, with its plan, its run folder under a queue root and the steps
-- the toolkit ran with their evidence. Its integration is the worker it is handed to, its job id
-- the run id in the ledger's form, so its id is `<worker>:<run id>`.
--
-- The number is the next free one on this branch (main holds 0032). The Guides branch takes 0031
-- too: the one that merges second takes the next numbers then.

-- processing ---------------------------------------------------------------------------------
ALTER TABLE processing_runs
    ADD COLUMN controller boolean NOT NULL DEFAULT false,
    -- The flow and the version it runs with (its name as it was then, for the journal's lines),
    -- and its queue class.
    ADD COLUMN flow_key text,
    ADD COLUMN flow_name text,
    ADD COLUMN flow_version integer,
    ADD COLUMN class text CHECK (class IN ('hand', 'rule', 'batch')),
    -- The plan the run was made with: every check with the file's value and its verdict, the
    -- settings resolved for the file, the output (`singularr_core::flow::run::Plan`).
    ADD COLUMN plan jsonb,
    -- The settings the person chose, laid over the flow's, by step kind.
    ADD COLUMN chosen jsonb,
    -- <queue root>/<flow key>/<run id>, the queue root by its id, and the Tdarr library the run is
    -- handed to.
    ADD COLUMN run_folder text,
    ADD COLUMN root text,
    ADD COLUMN library text,
    ADD COLUMN requested_by text,
    -- run.json as it was written, and result.json as the toolkit last wrote it.
    ADD COLUMN run_json jsonb,
    ADD COLUMN result jsonb,
    -- When it was handed to Tdarr (its record found), and when Tdarr last held a record of its
    -- file or had a worker on it: a record gone with no worker past the stuck setting is lost.
    ADD COLUMN handed_at timestamptz,
    ADD COLUMN seen_in_tdarr_at timestamptz,
    -- A failure: the step it failed at, and its class (`step`, `tdarr`, `lost`, `stage`,
    -- `enqueue`). The words are `detail`.
    ADD COLUMN failed_step integer,
    ADD COLUMN failure text,
    -- The act on its way for it: an enqueue, a record removal or a cancel.
    ADD COLUMN act_id bigint REFERENCES acts (id) ON DELETE SET NULL,
    -- A cancel was asked: the run closes cancelled whatever Tdarr says of its job after, once no
    -- worker is on it and its act on the way has settled.
    ADD COLUMN cancel_asked_at timestamptz,
    -- A retry: once the run is admitted again, Tdarr's record of its file is removed before the
    -- run is handed over.
    ADD COLUMN record_first boolean NOT NULL DEFAULT false,
    -- Its run folder was removed (owned roots only), and its record in Tdarr.
    ADD COLUMN folder_removed_at timestamptz,
    ADD COLUMN record_removed_at timestamptz,
    ADD CONSTRAINT processing_runs_controller_names_its_flow
        CHECK (NOT controller
               OR (flow_key IS NOT NULL AND flow_version IS NOT NULL AND class IS NOT NULL));

-- The controller's queue: its open runs by class, the oldest first.
CREATE INDEX processing_runs_queue ON processing_runs (class, created_at, id)
    WHERE controller AND state IN ('queued', 'staged', 'waiting', 'working', 'handing_back');

-- A source runs once at a time: one open run of the controller's per library file, in any flow.
CREATE UNIQUE INDEX processing_runs_one_open_source ON processing_runs (source_path)
    WHERE controller AND state IN ('queued', 'staged', 'waiting', 'working', 'handing_back');

-- The steps of a controller run, as the toolkit numbers them (from 0, join, Result and place
-- included): each one's state as its evidence says (`waiting` until it has some; `working` for
-- the step after the newest evidence while a worker is on the run), its times, its evidence file
-- as read (`steps/<index>-<kind>.json`) and the Tdarr job it ran in.
CREATE TABLE processing_run_steps (
    run       text NOT NULL REFERENCES processing_runs (id) ON DELETE CASCADE,
    index     integer NOT NULL CHECK (index >= 0),
    kind      text NOT NULL,
    state     text NOT NULL DEFAULT 'waiting'
              CHECK (state IN ('waiting', 'working', 'done', 'skipped', 'failed')),
    started   timestamptz,
    ended     timestamptz,
    evidence  jsonb,
    tdarr_job text,
    PRIMARY KEY (run, index)
);

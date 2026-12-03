-- Workers phase 2: connected-app calls from a running worker.

-- Connected-app calls a run made, held to the profile's limit.
ALTER TABLE worker_runs
    ADD COLUMN connection_calls INTEGER NOT NULL DEFAULT 0 CHECK (connection_calls >= 0);

-- Each worker's connected-app calls per UTC day, across all its runs, and of
-- those the calls to actions the provider does not mark read-only. Counted
-- by an upsert that refuses past the limit, so concurrent calls never pass it.
CREATE TABLE worker_connection_days (
    worker_id UUID NOT NULL REFERENCES worker_entities(id) ON DELETE CASCADE,
    day DATE NOT NULL,
    calls INTEGER NOT NULL DEFAULT 0 CHECK (calls >= 0),
    writes INTEGER NOT NULL DEFAULT 0 CHECK (writes >= 0),
    PRIMARY KEY (worker_id, day)
);

-- One row per connected-app call, recorded as pending before it is sent so
-- every call that may have reached an app is on record. Kept 30 days.
-- Never the arguments or the answer: they can hold people's details.
CREATE TABLE worker_connection_calls (
    id UUID PRIMARY KEY,
    run_id UUID NOT NULL REFERENCES worker_runs(id) ON DELETE CASCADE,
    worker_id UUID NOT NULL,
    -- Whose own connection the call used.
    run_as TEXT NOT NULL,
    app TEXT NOT NULL,
    action TEXT NOT NULL,
    read_only BOOLEAN NOT NULL,
    outcome TEXT NOT NULL CHECK (outcome IN ('pending', 'ok', 'error', 'refused')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at TIMESTAMPTZ
);
CREATE INDEX worker_connection_calls_run ON worker_connection_calls(run_id);
CREATE INDEX worker_connection_calls_created ON worker_connection_calls(created_at);

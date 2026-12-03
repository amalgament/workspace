-- The Prospecting app's run history (crates/prospecting): one row per search,
-- refresh or email lookup, written before the run spends anything and keyed
-- by its research run, so a retried request finds it and never pays twice.
-- What a run charged is read from research_run (crates/ai_billing), which
-- immediate settlement and recovery both write. It goes with its list, and
-- the list with its team.
CREATE TABLE prospecting_runs (
    -- The research run it is funded on (research_run.run_id).
    run_id UUID PRIMARY KEY,
    list_id UUID NOT NULL REFERENCES prospecting_lists (id) ON DELETE CASCADE,
    team_id UUID NOT NULL,
    user_id TEXT NOT NULL,
    action TEXT NOT NULL CHECK (action IN ('find', 'refresh', 'emails')),
    -- running: may spend; failed: its funding never opened, nothing spent;
    -- settled: paid for, its rows not saved; done: paid for and saved.
    status TEXT NOT NULL DEFAULT 'running'
        CHECK (status IN ('running', 'failed', 'settled', 'done')),
    added INT NOT NULL DEFAULT 0 CHECK (added >= 0),
    duplicates INT NOT NULL DEFAULT 0 CHECK (duplicates >= 0),
    calls INT NOT NULL DEFAULT 0 CHECK (calls >= 0),
    stopped TEXT,
    started_at TIMESTAMPTZ NOT NULL,
    finished_at TIMESTAMPTZ
);

-- A team's history, newest first.
CREATE INDEX prospecting_runs_team ON prospecting_runs (team_id, started_at DESC);
-- A list's history.
CREATE INDEX prospecting_runs_list ON prospecting_runs (list_id, started_at DESC);

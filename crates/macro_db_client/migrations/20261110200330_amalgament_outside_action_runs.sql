-- Outside actions per run (owner decision 2026-11-10): one run of a job
-- or an agent turn makes at most 100. A run is the agent action that opened
-- the turn, whichever replica its calls reach. Rows older than a day are
-- swept by the admission that next writes for the same organization.
SET LOCAL lock_timeout = '5s';

CREATE TABLE amalgament_outside_action_run (
    run_id UUID PRIMARY KEY,
    platform_org_id UUID NOT NULL,
    calls BIGINT NOT NULL DEFAULT 0 CHECK (calls >= 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX amalgament_outside_action_run_org_created_idx
    ON amalgament_outside_action_run (platform_org_id, created_at);

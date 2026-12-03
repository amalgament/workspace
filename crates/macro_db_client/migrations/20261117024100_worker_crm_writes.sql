-- CRM writes (contacts and pipeline entries) from a running worker
-- (crates/workspace_workers), held to a limit per run and per worker per UTC
-- day. Additive.
SET LOCAL lock_timeout = '5s';

ALTER TABLE worker_runs
    ADD COLUMN crm_writes INTEGER NOT NULL DEFAULT 0 CHECK (crm_writes >= 0);

-- Counted by an upsert that refuses past the limit, so concurrent calls
-- never pass it.
CREATE TABLE worker_crm_days (
    worker_id UUID NOT NULL REFERENCES worker_entities (id) ON DELETE CASCADE,
    day DATE NOT NULL,
    writes INTEGER NOT NULL DEFAULT 0 CHECK (writes >= 0),
    PRIMARY KEY (worker_id, day)
);

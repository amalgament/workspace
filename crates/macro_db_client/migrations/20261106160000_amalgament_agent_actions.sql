-- Agent actions charged to a linked platform organization's credits
-- (owner decision 2026-11-06).
-- Off unless the harness sets AMALGAMENT_AGENT_ACTIONS=on; with it off these
-- tables stay empty.
SET LOCAL lock_timeout = '5s';

-- The free daily allowance per organization: write units used today (UTC).
-- One row per organization per day, incremented atomically on admission.
CREATE TABLE amalgament_agent_action_day (
    platform_org_id UUID NOT NULL,
    day DATE NOT NULL,
    free_used BIGINT NOT NULL DEFAULT 0 CHECK (free_used >= 0),
    PRIMARY KEY (platform_org_id, day)
);

-- One row per admitted action with charged units (none for a fully free
-- action). It is recorded before its tool runs and settled when the tool
-- succeeds; only settled rows are batched with AI usage and charged. A
-- failed tool deletes its row; one never finished is never charged and is
-- removed after an hour.
CREATE TABLE amalgament_agent_action (
    id UUID PRIMARY KEY,
    platform_org_id UUID NOT NULL,
    macro_user_id TEXT NOT NULL,
    tool TEXT NOT NULL,
    writes BIGINT NOT NULL DEFAULT 0 CHECK (writes >= 0),
    bulk_units BIGINT NOT NULL DEFAULT 0 CHECK (bulk_units >= 0),
    import_units BIGINT NOT NULL DEFAULT 0 CHECK (import_units >= 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    settled_at TIMESTAMPTZ,
    amalgament_charge_batch_id UUID REFERENCES amalgament_ai_charge_batch (id) ON DELETE RESTRICT
);

CREATE INDEX amalgament_agent_action_unbatched_idx
    ON amalgament_agent_action (platform_org_id, created_at)
    WHERE amalgament_charge_batch_id IS NULL;
CREATE INDEX amalgament_agent_action_batch_idx
    ON amalgament_agent_action (amalgament_charge_batch_id);

-- A batch carries the action units it charges. Defaults keep existing rows
-- and writers valid; NOT NULL with a constant default takes no rewrite.
-- When a batch was last posted and not accepted (held or failed). The worker
-- posts the least recently tried first, so held batches never starve newer
-- ones.
ALTER TABLE amalgament_ai_charge_batch
    ADD COLUMN last_attempt_at TIMESTAMPTZ,
    -- Failed posts. Past STUCK_AFTER_ATTEMPTS the batch is logged as stuck for
    -- an operator; it is still posted, never dropped.
    ADD COLUMN failed_attempts INTEGER NOT NULL DEFAULT 0 CHECK (failed_attempts >= 0),
    ADD COLUMN writes BIGINT NOT NULL DEFAULT 0 CHECK (writes >= 0),
    ADD COLUMN bulk_units BIGINT NOT NULL DEFAULT 0 CHECK (bulk_units >= 0),
    ADD COLUMN import_units BIGINT NOT NULL DEFAULT 0 CHECK (import_units >= 0);

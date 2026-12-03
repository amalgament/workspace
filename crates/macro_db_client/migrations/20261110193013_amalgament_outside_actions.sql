-- Outside actions (owner decision 2026-11-10): a call a job or an agent
-- makes to an app outside the workspace through our Composio or Pipedream
-- account. They have their own free daily allowance per platform
-- organization, separate from agent writes, and a daily cap on every such
-- call, charged or not. Off unless the harness turns outside actions on;
-- until then these columns stay zero. A constant default takes no rewrite.
SET LOCAL lock_timeout = '5s';

ALTER TABLE amalgament_agent_action_day
    -- Free outside actions used today.
    ADD COLUMN outside_free_used BIGINT NOT NULL DEFAULT 0 CHECK (outside_free_used >= 0),
    -- Every outside action admitted today, free or charged, for the daily cap.
    ADD COLUMN outside_calls BIGINT NOT NULL DEFAULT 0 CHECK (outside_calls >= 0);

ALTER TABLE amalgament_agent_action
    ADD COLUMN outside_calls BIGINT NOT NULL DEFAULT 0 CHECK (outside_calls >= 0);

ALTER TABLE amalgament_ai_charge_batch
    ADD COLUMN outside_calls BIGINT NOT NULL DEFAULT 0 CHECK (outside_calls >= 0);

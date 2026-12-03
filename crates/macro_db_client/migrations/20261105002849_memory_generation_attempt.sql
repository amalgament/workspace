-- One memory generation attempt per user per period, whatever its outcome.
--
-- Memory rows are written only on success, so a judge rejection or a failure
-- used to leave the memory stale and let every later chat start another full
-- generation, concurrently when messages overlapped. A claim on this row is
-- taken atomically before generating: it is granted only when no attempt was
-- made within the period, so concurrent callers (agent_harness and
-- agent_inmem) get one generation, and a rejected or failed attempt waits for
-- the next period instead of retrying on every message.
--
-- Keyed by user_id with no foreign key, matching `memory`. Neither table is
-- removed by any user-deletion path today; when one is added, it must delete
-- rows from both.
CREATE TABLE IF NOT EXISTS memory_generation_attempt (
    user_id      TEXT PRIMARY KEY,
    attempted_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    -- NULL while in flight; then 'generated', 'rejected' or 'failed'.
    outcome      TEXT,
    finished_at  TIMESTAMPTZ
);

-- no-transaction
-- The charge worker finds counted usage no batch has taken yet, per user.
-- Partial: rows leave the index once batched. Built CONCURRENTLY so
-- completions keep writing; an INVALID leftover from an interrupted build
-- must be dropped by hand (DROP INDEX CONCURRENTLY) before a retry.
CREATE INDEX CONCURRENTLY IF NOT EXISTS ai_usage_amalgament_unbatched_idx
    ON ai_usage (user_id)
    WHERE count_usage = TRUE AND amalgament_charge_batch_id IS NULL;

-- no-transaction
-- The charge worker waits until a chat message has gone quiet before it
-- batches the message's calls, so one message is never priced in two
-- batches. Partial: only calls that serve a request. Built CONCURRENTLY so
-- completions keep writing; an INVALID leftover from an interrupted build
-- must be dropped by hand (DROP INDEX CONCURRENTLY) before a retry.
CREATE INDEX CONCURRENTLY IF NOT EXISTS ai_usage_request_id_idx
    ON ai_usage (request_id, created_at)
    WHERE request_id IS NOT NULL;

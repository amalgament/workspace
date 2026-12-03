-- A worker's own daily limit on email and message sends through connected
-- apps (crates/workspace_workers). The owner sets it from 1 to 500; 100
-- until they do. Sends are counted on their own, apart from the day's
-- other calls that may make changes. The constant defaults add the columns
-- without a rewrite; the checks go on NOT VALID and are validated in the
-- next migration, so no scan runs under this ALTER's exclusive lock.
SET LOCAL lock_timeout = '5s';

ALTER TABLE worker_entities
    ADD COLUMN daily_send_limit INTEGER NOT NULL DEFAULT 100;
ALTER TABLE worker_entities
    ADD CONSTRAINT worker_entities_daily_send_limit_range
        CHECK (daily_send_limit BETWEEN 1 AND 500) NOT VALID;

ALTER TABLE worker_connection_days
    ADD COLUMN sends INTEGER NOT NULL DEFAULT 0;
ALTER TABLE worker_connection_days
    ADD CONSTRAINT worker_connection_days_sends_nonnegative
        CHECK (sends >= 0) NOT VALID;

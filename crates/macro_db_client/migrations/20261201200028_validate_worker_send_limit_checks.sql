-- Validate the checks added NOT VALID in 20261201191730, in their own
-- transaction. VALIDATE takes a SHARE UPDATE EXCLUSIVE lock: reads and
-- writes go on meanwhile.
SET LOCAL lock_timeout = '5s';

ALTER TABLE worker_entities VALIDATE CONSTRAINT worker_entities_daily_send_limit_range;
ALTER TABLE worker_connection_days VALIDATE CONSTRAINT worker_connection_days_sends_nonnegative;

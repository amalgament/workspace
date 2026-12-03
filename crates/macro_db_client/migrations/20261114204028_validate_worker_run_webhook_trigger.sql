-- Validate the widened trigger check apart from the migration that added it,
-- so the scan does not hold that migration's exclusive lock.
ALTER TABLE worker_runs VALIDATE CONSTRAINT worker_runs_trigger_check;

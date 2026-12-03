-- Every row predates `amalgament_charge_batch_id` and is NULL, so this only
-- confirms the constraint. VALIDATE takes a lock that still allows inserts,
-- unlike the one adding the constraint, which is why the two are separate.
SET LOCAL lock_timeout = '5s';
ALTER TABLE ai_usage VALIDATE CONSTRAINT ai_usage_amalgament_charge_batch_id_fkey;

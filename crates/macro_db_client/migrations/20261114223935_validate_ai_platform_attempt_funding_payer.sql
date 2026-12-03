-- Validate the payer check outside the migration that installed it, so the
-- scan does not hold that migration's exclusive table lock.
SET LOCAL lock_timeout = '5s';

ALTER TABLE ai_platform_attempt_funding
    VALIDATE CONSTRAINT ai_platform_attempt_funding_payer_check;

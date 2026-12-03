-- Billable workspace AI usage charged to a linked platform organization's
-- credits. Each batch is posted once per attempt to the platform, which
-- charges it idempotently by batch id, so a retry never charges twice.
-- Batches are the billing record of what was sent and are never deleted;
-- `ai_usage` rows point at the batch that charged them.
SET LOCAL lock_timeout = '5s';

CREATE TABLE amalgament_ai_charge_batch (
    id UUID PRIMARY KEY,
    platform_org_id UUID NOT NULL,
    -- Sum over the batch's rows of ceil(total * 1e6), in millionths of a USD.
    cost_micros BIGINT NOT NULL CHECK (cost_micros >= 0),
    calls BIGINT NOT NULL CHECK (calls > 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    -- Set once the platform accepted the charge.
    charged_at TIMESTAMPTZ,
    -- What the platform charged, in cents.
    charged_minor BIGINT
);

-- The charge worker reads only batches the platform has not accepted yet.
CREATE INDEX amalgament_ai_charge_batch_uncharged_idx
    ON amalgament_ai_charge_batch (created_at)
    WHERE charged_at IS NULL;

-- NULL until a batch takes the row. Added NOT VALID so this only takes a
-- brief lock on `ai_usage`; later migrations index the column outside a
-- transaction and validate the constraint.
ALTER TABLE ai_usage ADD COLUMN amalgament_charge_batch_id UUID;
ALTER TABLE ai_usage ADD CONSTRAINT ai_usage_amalgament_charge_batch_id_fkey
    FOREIGN KEY (amalgament_charge_batch_id) REFERENCES amalgament_ai_charge_batch (id)
    ON DELETE RESTRICT
    NOT VALID;

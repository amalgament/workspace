-- An attempt whose run we lost (our crash or deploy) before the provider
-- reported anything is charged nothing; what it may have cost us is recorded
-- here so the loss can be measured and alerted on. Funding rows are retained,
-- never deleted, so a write-off lives as long as its hold.
CREATE TABLE ai_platform_attempt_write_off (
    invocation_id UUID PRIMARY KEY
        REFERENCES ai_platform_attempt_funding(invocation_id) ON DELETE RESTRICT,
    run_id UUID NOT NULL,
    organization_id UUID NOT NULL,
    forgone_provider_cost_micros BIGINT NOT NULL CHECK (forgone_provider_cost_micros >= 0),
    forgone_minor BIGINT NOT NULL CHECK (forgone_minor >= 0),
    reason TEXT NOT NULL CHECK (reason IN ('pending_past_deadline')),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX ai_platform_attempt_write_off_recorded_idx
    ON ai_platform_attempt_write_off (recorded_at);

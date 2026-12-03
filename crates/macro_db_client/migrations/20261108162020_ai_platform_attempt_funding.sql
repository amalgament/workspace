-- Add migration script here
-- A platform hold is durable before the provider may run. The financial journal
-- owns immutable request and provider evidence; this table retains the original
-- payer and hold when membership changes or delivery acknowledgements are lost.
CREATE TABLE ai_platform_attempt_funding (
    invocation_id UUID PRIMARY KEY REFERENCES ai_financial_invocation(invocation_id) ON DELETE RESTRICT,
    run_id UUID NOT NULL,
    organization_id UUID NOT NULL,
    reservation_id UUID NOT NULL UNIQUE,
    amount_minor BIGINT NOT NULL CHECK (amount_minor > 0),
    maximum_public_usage BIGINT NOT NULL CHECK (maximum_public_usage >= 0),
    max_provider_cost_micros BIGINT NOT NULL CHECK (max_provider_cost_micros >= 0),
    max_tokens BIGINT NOT NULL CHECK (max_tokens > 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    settled_at TIMESTAMPTZ,
    charged_minor BIGINT CHECK (charged_minor >= 0),
    CHECK ((settled_at IS NULL) = (charged_minor IS NULL))
);

CREATE INDEX ai_platform_attempt_funding_unsettled_idx
    ON ai_platform_attempt_funding (created_at, run_id, organization_id)
    WHERE settled_at IS NULL;

CREATE FUNCTION ai_platform_attempt_funding_immutable() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'platform funding retention requires explicit archival';
    END IF;
    IF NEW.invocation_id IS DISTINCT FROM OLD.invocation_id
        OR NEW.run_id IS DISTINCT FROM OLD.run_id
        OR NEW.organization_id IS DISTINCT FROM OLD.organization_id
        OR NEW.reservation_id IS DISTINCT FROM OLD.reservation_id
        OR NEW.amount_minor IS DISTINCT FROM OLD.amount_minor
        OR NEW.maximum_public_usage IS DISTINCT FROM OLD.maximum_public_usage
        OR NEW.max_provider_cost_micros IS DISTINCT FROM OLD.max_provider_cost_micros
        OR NEW.max_tokens IS DISTINCT FROM OLD.max_tokens
        OR NEW.created_at IS DISTINCT FROM OLD.created_at
        OR (OLD.settled_at IS NOT NULL AND
            (NEW.settled_at IS DISTINCT FROM OLD.settled_at
             OR NEW.charged_minor IS DISTINCT FROM OLD.charged_minor))
    THEN
        RAISE EXCEPTION 'platform funding facts are immutable';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER ai_platform_attempt_funding_immutable
    BEFORE UPDATE OR DELETE ON ai_platform_attempt_funding
    FOR EACH ROW EXECUTE FUNCTION ai_platform_attempt_funding_immutable();

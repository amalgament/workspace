-- A platform hold is lowered once its attempt's usage is known (the platform's
-- credits/trim), so a long agent turn holds what it has used rather than
-- every attempt's worst case until the run settles. amount_minor stays the
-- original hold; trimmed_minor is what the platform holds after the latest
-- trim. It may only fall, stays positive and at most the original, applies
-- only to a platform hold (never to an unbilled staff attempt, which holds
-- nothing), and is fixed once the attempt is settled.
ALTER TABLE ai_platform_attempt_funding ADD COLUMN trimmed_minor BIGINT;

CREATE OR REPLACE FUNCTION ai_platform_attempt_funding_immutable() RETURNS trigger LANGUAGE plpgsql AS $$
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
        OR NEW.staff_platform_user_id IS DISTINCT FROM OLD.staff_platform_user_id
        OR NEW.staff_day IS DISTINCT FROM OLD.staff_day
        OR (OLD.settled_at IS NOT NULL AND
            (NEW.settled_at IS DISTINCT FROM OLD.settled_at
             OR NEW.charged_minor IS DISTINCT FROM OLD.charged_minor
             OR NEW.trimmed_minor IS DISTINCT FROM OLD.trimmed_minor))
    THEN
        RAISE EXCEPTION 'platform funding facts are immutable';
    END IF;
    IF NEW.trimmed_minor IS DISTINCT FROM OLD.trimmed_minor AND (
        NEW.trimmed_minor IS NULL
        OR NEW.trimmed_minor < 1
        OR NEW.trimmed_minor > COALESCE(OLD.trimmed_minor, OLD.amount_minor)
        OR OLD.staff_platform_user_id IS NOT NULL)
    THEN
        RAISE EXCEPTION 'a platform hold is only lowered, and stays positive';
    END IF;
    RETURN NEW;
END;
$$;

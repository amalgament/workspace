-- Prepaid AI for listed staff. With prepaid AI on, the platform answers a
-- listed staff member's hold `{unbilled: true}` and holds nothing. The
-- workspace then funds the attempt against our own staff daily cap instead:
-- the attempt's maximum provider cost is held as pending staff cost, and
-- settlement replaces it with the attempt's real cost. A funded attempt
-- writes no ai_usage row, so this cost is kept here.
SET LOCAL lock_timeout = '5s';

ALTER TABLE amalgament_staff_cost_day
    ADD COLUMN pending_ai_micros BIGINT NOT NULL DEFAULT 0 CHECK (pending_ai_micros >= 0),
    ADD COLUMN prepaid_ai_micros BIGINT NOT NULL DEFAULT 0 CHECK (prepaid_ai_micros >= 0);

-- An unbilled staff attempt names the listed staff member and the UTC day
-- its pending cost was held on; it holds nothing on the platform, so its
-- amount is zero and settlement and release never call the platform for it.
-- Its reservation id is generated here and never sent anywhere.
ALTER TABLE ai_platform_attempt_funding
    ADD COLUMN staff_platform_user_id UUID,
    ADD COLUMN staff_day DATE;

ALTER TABLE ai_platform_attempt_funding
    DROP CONSTRAINT ai_platform_attempt_funding_amount_minor_check;

ALTER TABLE ai_platform_attempt_funding
    ADD CONSTRAINT ai_platform_attempt_funding_payer_check CHECK (
        (staff_platform_user_id IS NULL AND staff_day IS NULL AND amount_minor > 0)
        OR (staff_platform_user_id IS NOT NULL AND staff_day IS NOT NULL AND amount_minor = 0)
    ) NOT VALID;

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
             OR NEW.charged_minor IS DISTINCT FROM OLD.charged_minor))
    THEN
        RAISE EXCEPTION 'platform funding facts are immutable';
    END IF;
    RETURN NEW;
END;
$$;

-- Listed staff's AI cost on `day` recorded in ai_usage (work outside a
-- prepaid hold), over every account of theirs: their own links and their
-- seats. One definition for every staff cap check; the rest of the day's
-- cost is in amalgament_staff_cost_day. `staff_day` is a UTC day, bounded in
-- UTC whatever the session's TimeZone.
CREATE FUNCTION amalgament_staff_usage_micros(staff_user UUID, staff_day DATE)
RETURNS BIGINT LANGUAGE sql STABLE AS $$
    SELECT COALESCE(SUM(CEIL(COALESCE(usage.total, 0)::numeric * 1000000))::bigint, 0)
    FROM ai_usage AS usage
    WHERE usage.created_at >= (staff_day::timestamp AT TIME ZONE 'UTC')
      AND usage.created_at < ((staff_day + 1)::timestamp AT TIME ZONE 'UTC')
      AND usage.user_id IN (
          SELECT macro_user_id FROM amalgament_user_link WHERE platform_user_id = staff_user
          UNION
          SELECT macro_user_id FROM amalgament_staff_seat WHERE platform_user_id = staff_user
      )
$$;

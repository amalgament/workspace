-- A trusted host closes a run only after it has stopped creating provider
-- attempts. Recovery may then settle all of its original platform holds.
CREATE TABLE ai_platform_run_completion (
    run_id UUID PRIMARY KEY,
    closed_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    settled_at TIMESTAMPTZ,
    charged_minor BIGINT CHECK (charged_minor >= 0),
    CHECK ((settled_at IS NULL) = (charged_minor IS NULL))
);

CREATE INDEX ai_platform_run_completion_unsettled_idx
    ON ai_platform_run_completion (run_id)
    WHERE settled_at IS NULL;

CREATE FUNCTION ai_platform_run_completion_immutable() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'platform run completion retention requires explicit archival';
    END IF;
    IF NEW.run_id IS DISTINCT FROM OLD.run_id
        OR NEW.closed_at IS DISTINCT FROM OLD.closed_at
        OR (OLD.settled_at IS NOT NULL AND
            (NEW.settled_at IS DISTINCT FROM OLD.settled_at
             OR NEW.charged_minor IS DISTINCT FROM OLD.charged_minor))
    THEN
        RAISE EXCEPTION 'platform run completion facts are immutable';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER ai_platform_run_completion_immutable
    BEFORE UPDATE OR DELETE ON ai_platform_run_completion
    FOR EACH ROW EXECUTE FUNCTION ai_platform_run_completion_immutable();

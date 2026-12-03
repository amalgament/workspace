-- A mapped import's plan is what the person approved on its review card, so
-- it never changes once proposed: the copier may update progress, status
-- and its lease, never the mapping it copies with.
CREATE FUNCTION import_mapped_run_plan_immutable() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'import_mapped_run.plan cannot change once proposed'
        USING ERRCODE = 'check_violation';
END;
$$;

CREATE TRIGGER import_mapped_run_plan_immutable
    BEFORE UPDATE OF plan ON import_mapped_run
    FOR EACH ROW
    WHEN (NEW.plan IS DISTINCT FROM OLD.plan)
    EXECUTE FUNCTION import_mapped_run_plan_immutable();

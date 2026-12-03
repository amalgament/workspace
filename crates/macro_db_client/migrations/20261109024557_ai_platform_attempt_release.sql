-- An already closed run can release a hold only when the financial journal
-- proves the attempt was never admitted. Keep the fact after platform release
-- so a lost acknowledgement can replay without charging the released hold.
CREATE TABLE ai_platform_attempt_release (
    invocation_id UUID PRIMARY KEY REFERENCES ai_platform_attempt_funding(invocation_id) ON DELETE RESTRICT,
    reservation_id UUID NOT NULL UNIQUE,
    released_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE FUNCTION ai_platform_attempt_release_immutable() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'platform attempt release facts are immutable';
END;
$$;

CREATE TRIGGER ai_platform_attempt_release_immutable
    BEFORE UPDATE OR DELETE ON ai_platform_attempt_release
    FOR EACH ROW EXECUTE FUNCTION ai_platform_attempt_release_immutable();

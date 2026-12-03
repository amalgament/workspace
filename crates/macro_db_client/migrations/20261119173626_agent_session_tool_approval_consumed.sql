-- A code execution's call does not wait inside its program for the owner:
-- it opens a card and returns at once, and the program's rerun of the same
-- call, in the same turn, runs once the owner approved it. The approval is
-- used once; this records when it was. Nullable, so older writers and every
-- existing row stay valid.
ALTER TABLE agent_session_tool_approval
    ADD COLUMN consumed_at TIMESTAMPTZ;

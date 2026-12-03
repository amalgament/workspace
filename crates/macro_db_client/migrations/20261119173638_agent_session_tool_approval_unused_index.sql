-- no-transaction
CREATE INDEX CONCURRENTLY agent_session_tool_approval_unused
ON agent_session_tool_approval (agent_session_id, request_id)
WHERE status = 'approved' AND consumed_at IS NULL;

-- The charge batch worker skips usage whose message the prepaid journal
-- already funds; look holds up by their run (the chat message id).
CREATE INDEX ai_platform_attempt_funding_run_idx
    ON ai_platform_attempt_funding (run_id);

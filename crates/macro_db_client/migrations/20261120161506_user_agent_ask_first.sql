-- Ask first: whether the in-workspace AI waits for the person's approval
-- before changing anything in a turn they prompted themselves. On unless
-- they turn it off, so a missing row and a new row both ask.
ALTER TABLE user_agent_coding_preferences
    ADD COLUMN ask_first BOOLEAN NOT NULL DEFAULT true;

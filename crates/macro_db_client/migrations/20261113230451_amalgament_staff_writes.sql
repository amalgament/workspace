-- Writes a staff support seat made in a client workspace today. They are
-- never charged and never take the organization's free writes; they are
-- counted here only for the daily backstop (owner decision 2026-11-13).
ALTER TABLE amalgament_agent_action_day
    ADD COLUMN staff_writes BIGINT NOT NULL DEFAULT 0 CHECK (staff_writes >= 0);

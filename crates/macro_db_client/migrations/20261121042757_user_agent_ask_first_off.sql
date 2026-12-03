-- Ask first is off for launch (owner decision, 2026-11-21). The column was
-- added as on for everyone (20261120161506), which nobody chose except test
-- seats, so every saved choice goes back to off and a new row starts off.
ALTER TABLE user_agent_coding_preferences
    ALTER COLUMN ask_first SET DEFAULT false;

UPDATE user_agent_coding_preferences
SET ask_first = false
WHERE ask_first;

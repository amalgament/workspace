-- Amalgament: upstream's 20261103172624 turned email read receipts on for every
-- inbox and made on the default. Here the setting has no visible toggle and the
-- tracking image address is not a public one, so every outgoing email would
-- carry a broken tracking image nobody chose. Put the default and every row
-- back to off. No inbox could have chosen on between the two migrations: they
-- apply in the same run.
ALTER TABLE email_settings ALTER COLUMN read_receipts_enabled SET DEFAULT FALSE;
UPDATE email_settings SET read_receipts_enabled = FALSE WHERE read_receipts_enabled;

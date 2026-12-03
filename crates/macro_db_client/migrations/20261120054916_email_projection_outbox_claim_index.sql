-- no-transaction
-- The claim orders by (is_import, available_at, id), naming both is_import
-- values, so live rows come first and the scan stops at the first due row.
CREATE INDEX CONCURRENTLY IF NOT EXISTS email_projection_outbox_claim
ON email_projection_outbox (is_import, available_at, id);

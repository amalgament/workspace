-- Rows a database took through its webhooks each UTC day. Webhook rows are
-- imports, never charged or counted against any allowance; this only caps a
-- database at a daily maximum (owner decision 2026-11-13).
CREATE TABLE database_webhook_rows_daily (
    database_id UUID NOT NULL REFERENCES database_entities(database_id) ON DELETE CASCADE,
    day DATE NOT NULL,
    rows BIGINT NOT NULL DEFAULT 0 CHECK (rows >= 0),
    PRIMARY KEY (database_id, day)
);

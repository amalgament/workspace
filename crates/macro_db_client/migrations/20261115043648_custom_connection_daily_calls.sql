-- Calls are also counted per UTC day for each connection's daily cap: a row
-- per window kind ('minute' or 'day') and window start. The table is new
-- and small, so its key is rebuilt in place.
ALTER TABLE custom_connection_calls
    ADD COLUMN window_kind TEXT NOT NULL DEFAULT 'minute'
        CHECK (window_kind IN ('minute', 'day'));
ALTER TABLE custom_connection_calls DROP CONSTRAINT custom_connection_calls_pkey;
ALTER TABLE custom_connection_calls
    ADD PRIMARY KEY (connection_id, window_kind, window_start);

-- Calls through each custom connection per UTC minute, for its rate limit.
-- A call is counted by one upsert that only adds while under the cap, so
-- concurrent calls can never pass it. Old windows of a connection are
-- deleted when it is next called; rows go with their connection.
CREATE TABLE custom_connection_calls (
    connection_id UUID NOT NULL REFERENCES custom_connections(id) ON DELETE CASCADE,
    window_start TIMESTAMPTZ NOT NULL,
    calls INTEGER NOT NULL CHECK (calls >= 1),
    PRIMARY KEY (connection_id, window_start)
);

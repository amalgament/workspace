-- Connecting or disconnecting an app from a tool (crates/pipedream_mcp).
--
-- A connection's purpose: kept on purpose (a synced mailbox, a calendar, an
-- app the agent uses), or connected once to import, then disconnected when
-- the import is done. Existing connections were all kept on purpose.
SET LOCAL lock_timeout = '1s';

ALTER TABLE pipedream_mcp_connections
    ADD COLUMN purpose TEXT NOT NULL DEFAULT 'keep'
        CHECK (purpose IN ('keep', 'one_time_import'));

-- What a tool asked for, finished by the person in their own session: a
-- connect link the agent hands over opens a workspace page that shows this
-- row (the app and the purpose, which the person may change) and only then
-- starts the provider's flow; a disconnect over MCP is confirmed by a second
-- call naming its code. Short-lived, used once, never reused.
CREATE TABLE connection_intents (
    id           UUID        PRIMARY KEY,
    user_id      TEXT        NOT NULL REFERENCES "User"(id) ON UPDATE CASCADE ON DELETE CASCADE,
    app_slug     TEXT        NOT NULL CHECK (char_length(app_slug) BETWEEN 1 AND 100),
    kind         TEXT        NOT NULL CHECK (kind IN ('connect', 'disconnect')),
    -- The purpose a connect asks for; the person confirms or changes it.
    purpose      TEXT        CHECK (purpose IN ('keep', 'one_time_import')),
    created_at   TIMESTAMPTZ NOT NULL,
    expires_at   TIMESTAMPTZ NOT NULL,
    confirmed_at TIMESTAMPTZ,
    used_at      TIMESTAMPTZ,
    CHECK ((kind = 'connect') = (purpose IS NOT NULL)),
    CHECK (expires_at > created_at)
);

-- Counting a person's recent intents (the per-person rate limit) and
-- finding the one a completed connection names.
CREATE INDEX connection_intents_user_idx ON connection_intents (user_id, created_at);

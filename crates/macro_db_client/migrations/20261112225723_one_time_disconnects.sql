-- Connections made once to import that the import sweeper disconnected
-- after a clean import (crates/pipedream_mcp, crates/import). The
-- connection row is gone; this is what lets the person's connection list
-- say "Disconnected after import" (with how to revoke the grant in the app
-- itself), and what the sweeper retries the provider account's deletion
-- from until it succeeds, so no grant outlives its row unnoticed.
CREATE TABLE one_time_disconnects (
    user_id             TEXT        NOT NULL REFERENCES "User"(id) ON UPDATE CASCADE ON DELETE CASCADE,
    app_slug            TEXT        NOT NULL,
    -- The provider account whose grant is deleted.
    account_id          TEXT        NOT NULL,
    server_name         TEXT        NOT NULL,
    disconnected_at     TIMESTAMPTZ NOT NULL,
    -- Set once the provider confirmed the account is gone.
    provider_deleted_at TIMESTAMPTZ,
    -- Provider deletions tried, and when the last one was.
    provider_attempts   SMALLINT    NOT NULL DEFAULT 0 CHECK (provider_attempts >= 0),
    last_attempt_at     TIMESTAMPTZ,
    -- When we were told the deletion keeps failing (once).
    alerted_at          TIMESTAMPTZ,
    PRIMARY KEY (user_id, app_slug, account_id)
);

-- The sweeper's retry queue: deletions not yet confirmed.
CREATE INDEX one_time_disconnects_pending_idx
    ON one_time_disconnects (last_attempt_at)
    WHERE provider_deleted_at IS NULL;

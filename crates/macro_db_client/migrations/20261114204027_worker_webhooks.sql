-- A worker's inbound webhook: a secret URL whose calls run the worker as
-- the person who turned it on, on the version they approved to run
-- unattended. The token is shown once and stored only as its SHA-256.
CREATE TABLE worker_webhooks (
    id UUID PRIMARY KEY,
    worker_id UUID NOT NULL REFERENCES worker_entities(id) ON DELETE CASCADE,
    -- The worker's team when the webhook was turned on.
    team_id UUID NOT NULL REFERENCES team(id) ON DELETE CASCADE,
    -- SHA-256 of the token the URL carries; the token itself is never kept.
    token_hash BYTEA NOT NULL UNIQUE CHECK (octet_length(token_hash) = 32),
    -- A random id to tell addresses apart, never derived from the token;
    -- replaced when the token is.
    display_id TEXT NOT NULL,
    -- Turning a webhook off revokes it, so this is false exactly when
    -- revoked_at is set; a call is taken only while it is true.
    enabled BOOLEAN NOT NULL DEFAULT true,
    -- Who turned it on; its runs use their rights and their approval.
    created_by TEXT NOT NULL REFERENCES "User"(id) ON DELETE CASCADE ON UPDATE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- The last time its token was replaced; the old token stops at once.
    rotated_at TIMESTAMPTZ,
    revoked_at TIMESTAMPTZ,
    -- The last call that reached it with a valid token, and what came of it.
    last_delivery_at TIMESTAMPTZ,
    last_delivery_outcome TEXT CHECK (last_delivery_outcome IN (
        'accepted', 'paused', 'not_approved', 'refused', 'rate_limited'
    )),
    -- A fixed one-minute window of the calls it took, which caps both its
    -- runs and its delivery records per minute.
    window_started_at TIMESTAMPTZ,
    window_count INTEGER NOT NULL DEFAULT 0 CHECK (window_count >= 0)
);
-- One live webhook per worker.
CREATE UNIQUE INDEX worker_webhooks_one_live ON worker_webhooks(worker_id)
    WHERE revoked_at IS NULL;

-- Widened without a scan; the next migration validates it.
ALTER TABLE worker_runs DROP CONSTRAINT worker_runs_trigger_check;
ALTER TABLE worker_runs ADD CONSTRAINT worker_runs_trigger_check
    CHECK (trigger IN ('manual', 'schedule', 'event', 'app', 'mcp', 'webhook')) NOT VALID;

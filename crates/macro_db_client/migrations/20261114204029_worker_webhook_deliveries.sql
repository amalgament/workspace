-- Every call a worker's webhook took past its rate, token and run checks,
-- and the body-less outline of every call it refused after the token: the
-- record a later fix or replay starts from, and the durable queue of the
-- runs the calls start. Rows are kept 7 days.
CREATE TABLE worker_webhook_deliveries (
    id UUID PRIMARY KEY,
    webhook_id UUID NOT NULL REFERENCES worker_webhooks(id) ON DELETE CASCADE,
    worker_id UUID NOT NULL REFERENCES worker_entities(id) ON DELETE CASCADE,
    team_id UUID NOT NULL REFERENCES team(id) ON DELETE CASCADE,
    received_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    content_type TEXT NOT NULL,
    size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0 AND size_bytes <= 262144),
    body_sha256 BYTEA NOT NULL CHECK (octet_length(body_sha256) = 32),
    -- The sender's Idempotency-Key, X-Request-Id or X-Event-Id header
    -- ('header'), else the body's SHA-256 ('body', a repeat only within ten
    -- minutes).
    idempotency_key TEXT NOT NULL,
    key_source TEXT NOT NULL CHECK (key_source IN ('header', 'body')),
    -- Whether this call holds its key: the one call that runs for it. A call
    -- whose run could not start in time lets the key go, so a retry runs.
    claims_key BOOLEAN NOT NULL,
    -- The body and the request's headers, kept only on a call whose run is
    -- still to happen, and dropped once it ran or gave up.
    raw_body TEXT,
    input_headers JSONB,
    outcome TEXT NOT NULL CHECK (outcome IN (
        'queued', 'starting', 'accepted', 'withdrawn', 'not_started', 'duplicate', 'paused',
        'not_approved', 'refused'
    )),
    -- The run it starts, or for a duplicate the run of the call it repeats.
    run_id UUID,
    -- A queued run waits until then; a run that could not start yet backs
    -- off 30 seconds, doubling, at most 5 minutes, for up to an hour.
    next_attempt_at TIMESTAMPTZ,
    deferrals SMALLINT NOT NULL DEFAULT 0 CHECK (deferrals >= 0),
    -- A starting run's host holds it until then; past it, another host takes
    -- it over.
    lease_until TIMESTAMPTZ
);
-- One call holds a key at a time; a repeat conflicts here, atomically.
CREATE UNIQUE INDEX worker_webhook_deliveries_key ON worker_webhook_deliveries
    (webhook_id, idempotency_key) WHERE claims_key;
CREATE INDEX worker_webhook_deliveries_worker ON worker_webhook_deliveries
    (worker_id, received_at DESC);
CREATE INDEX worker_webhook_deliveries_received ON worker_webhook_deliveries (received_at);
CREATE INDEX worker_webhook_deliveries_due ON worker_webhook_deliveries (next_attempt_at)
    WHERE outcome IN ('queued', 'starting');

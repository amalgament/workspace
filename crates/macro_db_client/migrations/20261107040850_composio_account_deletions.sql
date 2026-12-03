-- Composio connected accounts whose deletion at Composio failed, retried by
-- the pubsub workers until Composio confirms (a missing account counts as
-- deleted). A row is the account id alone: the link it backed may already be
-- purged, so there is no foreign key, and the row is deleted once Composio
-- confirms or after the retry budget is spent.
--
-- The table is new and empty, so no lock or concurrent index is needed.
SET LOCAL lock_timeout = '5s';

CREATE TABLE composio_account_deletions (
    connected_account_id TEXT PRIMARY KEY,
    attempts             INT NOT NULL DEFAULT 0,
    next_attempt_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_at           TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- The retry claims due rows in due order.
CREATE INDEX composio_account_deletions_due_idx
    ON composio_account_deletions (next_attempt_at);

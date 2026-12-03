-- Shared connections (crates/pipedream_mcp, SECURITY.md there).
--
-- The person who connected an app may let their team, or chosen members of
-- it, use that connection through their AI. A call through a share runs on
-- the owner's provider account; whether it may run is decided per call from
-- these rows, the team membership of both people, and the live connection.
SET LOCAL lock_timeout = '1s';

CREATE TABLE connection_shares (
    id          UUID        PRIMARY KEY,
    -- The connection: its owner and app. Disconnecting deletes the
    -- connection row, and with it every grant on it.
    owner_id    TEXT        NOT NULL,
    app_slug    TEXT        NOT NULL,
    -- The provider account the owner shared. A reconnect that replaces the
    -- account leaves the grant inert: it was given for the old one.
    account_id  TEXT        NOT NULL,
    -- The owner's team when they shared; the grant reaches only while both
    -- people are still on it.
    team_id     UUID        NOT NULL REFERENCES team(id) ON DELETE CASCADE,
    -- One member, or NULL for the whole team.
    grantee_id  TEXT        REFERENCES "User"(id) ON UPDATE CASCADE ON DELETE CASCADE,
    mode        TEXT        NOT NULL CHECK (mode IN ('read_only', 'read_write')),
    granted_by  TEXT        NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL,
    revoked_at  TIMESTAMPTZ,
    FOREIGN KEY (owner_id, app_slug)
        REFERENCES pipedream_mcp_connections (user_id, app_slug)
        ON UPDATE CASCADE ON DELETE CASCADE,
    CHECK (grantee_id IS NULL OR grantee_id <> owner_id),
    CHECK (revoked_at IS NULL OR revoked_at >= created_at)
);

-- At most one live grant per connection and grantee (the team counts as
-- one grantee); sharing again replaces it.
CREATE UNIQUE INDEX connection_shares_live_idx
    ON connection_shares (owner_id, app_slug, COALESCE(grantee_id, ''))
    WHERE revoked_at IS NULL;

-- The grants reaching a person: to them by name, or to their team.
CREATE INDEX connection_shares_grantee_idx
    ON connection_shares (grantee_id) WHERE revoked_at IS NULL;
CREATE INDEX connection_shares_team_idx
    ON connection_shares (team_id) WHERE revoked_at IS NULL AND grantee_id IS NULL;

-- Every use of a connection through a share: who, which tool, when, and how
-- it ended. Never arguments or results. Kept after the grant or connection
-- is gone, so the owner can still see who used it, for 30 days (the
-- agent harness prunes older rows). A call through a write share is
-- recorded `pending` before it is sent and refused if that cannot be
-- written; the outcome replaces it after.
CREATE TABLE connection_share_uses (
    id          UUID        PRIMARY KEY,
    -- NULL when no live grant matched (the call was refused).
    share_id    UUID,
    owner_id    TEXT        NOT NULL REFERENCES "User"(id) ON UPDATE CASCADE ON DELETE CASCADE,
    app_slug    TEXT        NOT NULL,
    -- The provider account the call ran on: the owner's quota is per
    -- connection, so daily limits count across all its shares.
    account_id  TEXT        NOT NULL,
    grantee_id  TEXT        NOT NULL REFERENCES "User"(id) ON UPDATE CASCADE ON DELETE CASCADE,
    tool        TEXT        NOT NULL CHECK (char_length(tool) BETWEEN 1 AND 200),
    -- Whether the provider marks the action read-only; the others count
    -- toward a share's separate write limit.
    read_only   BOOLEAN     NOT NULL,
    outcome     TEXT        NOT NULL CHECK (outcome IN ('pending', 'ok', 'error', 'refused')),
    used_at     TIMESTAMPTZ NOT NULL
);

-- A share's calls in the last minute, for its per-minute limit.
CREATE INDEX connection_share_uses_share_idx
    ON connection_share_uses (share_id, used_at) WHERE share_id IS NOT NULL;
-- A connection's calls today across all its shares, for its daily limits.
CREATE INDEX connection_share_uses_connection_idx
    ON connection_share_uses (owner_id, app_slug, account_id, used_at);
-- The retention sweep.
CREATE INDEX connection_share_uses_used_at_idx ON connection_share_uses (used_at);

CREATE INDEX connection_share_uses_owner_idx
    ON connection_share_uses (owner_id, app_slug, used_at DESC);
CREATE INDEX connection_share_uses_grantee_idx
    ON connection_share_uses (grantee_id, used_at DESC);

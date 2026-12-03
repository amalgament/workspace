-- Shared custom MCP servers (crates/mcp_client, SECURITY.md there).
--
-- The person who added a custom MCP server may let their team, or chosen
-- members of it, use that server through their AI. A call through a share
-- runs with the owner's stored token; whether it may run is decided per call
-- from these rows, the team membership of both people, and the live server
-- row. Modelled on connection_shares (20261113215212).
SET LOCAL lock_timeout = '5s';

CREATE TABLE mcp_server_shares (
    id          UUID        PRIMARY KEY,
    -- The server: its owner and URL. Removing the server deletes its row,
    -- and with it every grant on it.
    owner_id    TEXT        NOT NULL,
    server_url  TEXT        NOT NULL,
    -- The owner's team when they shared; the grant reaches only while both
    -- people are still on it.
    team_id     UUID        NOT NULL REFERENCES team(id) ON DELETE CASCADE,
    -- One member, or NULL for the whole team.
    grantee_id  TEXT        REFERENCES "User"(id) ON UPDATE CASCADE ON DELETE CASCADE,
    mode        TEXT        NOT NULL CHECK (mode IN ('read_only', 'read_write')),
    granted_by  TEXT        NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL,
    revoked_at  TIMESTAMPTZ,
    FOREIGN KEY (owner_id, server_url)
        REFERENCES mcp_servers (user_id, url)
        ON UPDATE CASCADE ON DELETE CASCADE,
    CHECK (grantee_id IS NULL OR grantee_id <> owner_id),
    CHECK (revoked_at IS NULL OR revoked_at >= created_at)
);

-- At most one live grant per server and grantee (the team counts as one
-- grantee); sharing again replaces it.
CREATE UNIQUE INDEX mcp_server_shares_live_idx
    ON mcp_server_shares (owner_id, server_url, COALESCE(grantee_id, ''))
    WHERE revoked_at IS NULL;

-- The grants reaching a person: to them by name, or to their team.
CREATE INDEX mcp_server_shares_grantee_idx
    ON mcp_server_shares (grantee_id) WHERE revoked_at IS NULL;
CREATE INDEX mcp_server_shares_team_idx
    ON mcp_server_shares (team_id) WHERE revoked_at IS NULL AND grantee_id IS NULL;

-- Every use of a server through a share: who, which tool, when, and how it
-- ended. Never arguments or results. Kept after the grant or the server is
-- gone, so the owner can still see who used it, for 30 days (the agent
-- harness prunes older rows). A call is recorded `pending` before it is
-- sent and refused if that cannot be written; the outcome replaces it after.
CREATE TABLE mcp_server_share_uses (
    id          UUID        PRIMARY KEY,
    -- NULL when no live grant matched (the call was refused).
    share_id    UUID,
    owner_id    TEXT        NOT NULL REFERENCES "User"(id) ON UPDATE CASCADE ON DELETE CASCADE,
    server_url  TEXT        NOT NULL,
    grantee_id  TEXT        NOT NULL REFERENCES "User"(id) ON UPDATE CASCADE ON DELETE CASCADE,
    tool        TEXT        NOT NULL CHECK (char_length(tool) BETWEEN 1 AND 200),
    -- Whether the server marks the tool read-only; the others count toward
    -- a server's separate write limit.
    read_only   BOOLEAN     NOT NULL,
    outcome     TEXT        NOT NULL CHECK (outcome IN ('pending', 'ok', 'error', 'refused')),
    used_at     TIMESTAMPTZ NOT NULL
);

-- A share's calls in the last minute, for its per-minute limit.
CREATE INDEX mcp_server_share_uses_share_idx
    ON mcp_server_share_uses (share_id, used_at) WHERE share_id IS NOT NULL;
-- A server's calls across all its shares, for its limits and the owner's
-- use log.
CREATE INDEX mcp_server_share_uses_server_idx
    ON mcp_server_share_uses (owner_id, server_url, used_at);
-- The retention sweep.
CREATE INDEX mcp_server_share_uses_used_at_idx ON mcp_server_share_uses (used_at);
CREATE INDEX mcp_server_share_uses_grantee_idx
    ON mcp_server_share_uses (grantee_id, used_at DESC);

-- A shared server its grantee hid for themselves: it stays shared, and is
-- left out of that person's tools until they show it again. Goes with the
-- server or the person.
CREATE TABLE mcp_server_share_hidden (
    grantee_id  TEXT        NOT NULL REFERENCES "User"(id) ON UPDATE CASCADE ON DELETE CASCADE,
    owner_id    TEXT        NOT NULL,
    server_url  TEXT        NOT NULL,
    hidden_at   TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (grantee_id, owner_id, server_url),
    FOREIGN KEY (owner_id, server_url)
        REFERENCES mcp_servers (user_id, url)
        ON UPDATE CASCADE ON DELETE CASCADE
);

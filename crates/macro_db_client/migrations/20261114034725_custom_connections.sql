-- A custom connection is a team's stored login to an outside REST API that
-- the workspace has no built-in app for. A worker reaches it only through
-- the harness, which adds the login to each call; the login never leaves
-- the server. Everything secret lives in `secrets`, sealed with AES-256-GCM
-- (nonce then ciphertext, bound to the team and connection); the rest is
-- plain so it can be listed.
CREATE TABLE custom_connections (
    id UUID PRIMARY KEY,
    team_id UUID NOT NULL REFERENCES team(id) ON DELETE CASCADE,
    name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 200),
    -- The exact https hostnames calls may go to; the first is the default.
    hosts TEXT[] NOT NULL CHECK (cardinality(hosts) BETWEEN 1 AND 10),
    auth_kind TEXT NOT NULL CHECK (
        auth_kind IN ('bearer', 'header', 'basic', 'oauth_password', 'oauth_client_credentials')
    ),
    -- The header a `header` login is sent in.
    header_name TEXT,
    -- Where an OAuth login gets its token; its host is one of `hosts`.
    token_url TEXT,
    -- The OAuth scope asked for, when the API wants one.
    scope TEXT,
    -- The sealed login; NULL until a person enters it.
    secrets BYTEA,
    -- Bumped each time the login is replaced, so cached tokens are dropped.
    secret_version INTEGER NOT NULL DEFAULT 0,
    -- Off: only GET and HEAD calls.
    writes_allowed BOOLEAN NOT NULL DEFAULT FALSE,
    -- Provenance only; the connection belongs to the team.
    created_by TEXT REFERENCES "User"(id) ON DELETE SET NULL ON UPDATE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Leads with team_id, so it is also the "connections of a team" index.
CREATE UNIQUE INDEX custom_connections_team_name_key
    ON custom_connections (team_id, lower(name));

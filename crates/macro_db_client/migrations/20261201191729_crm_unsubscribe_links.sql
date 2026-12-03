-- Unsubscribe links on messages a team sent to one person (crates/crm,
-- domain/dnd/unsubscribe.rs). Only the token's SHA-256 is kept, never the
-- token. Following a link marks `address` do not contact on email for the
-- team, through crm_contact_dnd and its audit; a link stays usable, and
-- using it again changes nothing.
SET LOCAL lock_timeout = '5s';

CREATE TABLE crm_unsubscribe_links (
    token_sha256 BYTEA       NOT NULL CHECK (octet_length(token_sha256) = 32),
    team_id      UUID        NOT NULL REFERENCES team (id) ON DELETE CASCADE,
    -- Lowercased and trimmed, as crm_contact_dnd keeps it.
    address      TEXT        NOT NULL CHECK (char_length(address) BETWEEN 3 AND 320),
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- The first time it was followed.
    used_at      TIMESTAMPTZ,
    PRIMARY KEY (token_sha256, team_id)
);

CREATE INDEX crm_unsubscribe_links_team_idx ON crm_unsubscribe_links (team_id);

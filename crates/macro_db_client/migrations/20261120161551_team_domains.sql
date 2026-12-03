-- Hostnames a business connects so its published apps are served on its
-- own domain. A hostname belongs to at most one business (primary key).
-- Deleting the team removes its hostnames; the Cloudflare hostname and the
-- route are removed by the service before a row is deleted.
CREATE TABLE team_domains (
    hostname text PRIMARY KEY CHECK (hostname = lower(hostname) AND length(hostname) BETWEEN 4 AND 253),
    team_id uuid NOT NULL REFERENCES team (id) ON DELETE CASCADE,
    state text NOT NULL CHECK (state IN ('pending', 'active')),
    is_primary boolean NOT NULL DEFAULT false,
    custom_hostname_id text,
    challenge_name text,
    challenge_value text,
    added_at timestamptz NOT NULL,
    added_by text NOT NULL
);

CREATE INDEX team_domains_team_id_idx ON team_domains (team_id);

-- The background check reads pending hostnames, oldest first.
CREATE INDEX team_domains_pending_idx ON team_domains (added_at) WHERE state = 'pending';

-- One primary per business.
CREATE UNIQUE INDEX team_domains_one_primary_idx ON team_domains (team_id) WHERE is_primary;

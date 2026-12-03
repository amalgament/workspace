-- Team memory: facts about a team's business that every current member's
-- agents read. New tables only, so nothing running is affected.

-- One document per team, edited line by line against a revision like
-- memory_explicit. Removed with its team.
CREATE TABLE team_memory (
    team_id UUID PRIMARY KEY REFERENCES team(id) ON DELETE CASCADE,
    content TEXT NOT NULL DEFAULT '',
    revision BIGINT NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- Who changed what, for admins. Kept by user id text so a member who leaves
-- (or whose account is deleted) does not erase the team's history.
CREATE TABLE team_memory_event (
    id UUID PRIMARY KEY,
    team_id UUID NOT NULL REFERENCES team(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL,
    action TEXT NOT NULL CHECK (action IN ('insert', 'replace', 'delete', 'accept')),
    content TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX team_memory_event_team_idx ON team_memory_event (team_id, created_at);

-- Facts an agent proposed. Nothing here reaches a prompt: a team admin
-- accepts a proposal (its line is appended to team_memory) or dismisses it.
CREATE TABLE team_memory_proposal (
    id UUID PRIMARY KEY,
    team_id UUID NOT NULL REFERENCES team(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL,
    content TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    decided_by TEXT,
    decided_at TIMESTAMPTZ,
    accepted BOOLEAN,
    CHECK ((decided_at IS NULL) = (accepted IS NULL) AND (decided_at IS NULL) = (decided_by IS NULL))
);
-- The same fact proposed twice while pending is one proposal.
CREATE UNIQUE INDEX team_memory_proposal_pending_idx
    ON team_memory_proposal (team_id, content) WHERE decided_at IS NULL;

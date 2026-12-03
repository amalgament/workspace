-- Explicit links only. A platform assertion never creates a Macro user or team.
-- The bridge reads these links together with live team_user membership.
CREATE TABLE amalgament_user_link (
    platform_user_id UUID PRIMARY KEY,
    macro_user_id TEXT NOT NULL UNIQUE REFERENCES "User" (id) ON DELETE RESTRICT,
    linked_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE amalgament_team_link (
    platform_org_id UUID PRIMARY KEY,
    macro_team_id UUID NOT NULL UNIQUE REFERENCES team (id) ON DELETE RESTRICT,
    linked_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

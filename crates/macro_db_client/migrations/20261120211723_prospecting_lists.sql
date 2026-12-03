-- The Prospecting app's saved lists (crates/prospecting). Each list's rows
-- live in an ordinary workspace database, owned by the person who made it
-- and shared with the team; this registry keeps what the app needs on top:
-- the search it came from (so a refresh reruns it exactly) and which column
-- holds which field. A list goes with its team; its database is a normal
-- item and follows the database's own lifecycle.
CREATE TABLE prospecting_lists (
    id UUID PRIMARY KEY,
    team_id UUID NOT NULL REFERENCES team (id) ON DELETE CASCADE,
    database_id UUID NOT NULL UNIQUE,
    table_id UUID NOT NULL,
    name TEXT NOT NULL CHECK (char_length(name) BETWEEN 1 AND 120),
    kind TEXT NOT NULL CHECK (kind IN ('companies', 'people')),
    recipe JSONB NOT NULL,
    -- Field name to column id, for this list's database table.
    columns JSONB NOT NULL,
    rows INT NOT NULL DEFAULT 0 CHECK (rows >= 0),
    user_id TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    refreshed_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX prospecting_lists_team ON prospecting_lists (team_id, created_at DESC);

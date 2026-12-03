-- What a person tells the assistant about themselves, per team.
--
-- Layer 2 of the memory redesign: user-stated context that the chat injects
-- into its system prompt, alongside the live work context and the bounded AI
-- profile. Keyed by team as well as user, so notes stay with the workspace
-- they were written in; team_id is NULL for a person with no team.
--
-- kind 'about_me' is the single editable note (at most one per user and
-- team); kind 'remembered' is a fact saved during chat ("remember that ...").
CREATE TABLE IF NOT EXISTS user_memory_note (
    id         UUID PRIMARY KEY,
    user_id    TEXT NOT NULL,
    team_id    UUID REFERENCES team(id) ON DELETE CASCADE,
    kind       TEXT NOT NULL CHECK (kind IN ('about_me', 'remembered')),
    body       TEXT NOT NULL CHECK (char_length(body) BETWEEN 1 AND 4000),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- One editable note per user and team, including the no-team case.
CREATE UNIQUE INDEX IF NOT EXISTS user_memory_note_about_me_unique
    ON user_memory_note (user_id, team_id) NULLS NOT DISTINCT
    WHERE kind = 'about_me';

-- Reads list a user's notes for one team, newest first.
CREATE INDEX IF NOT EXISTS user_memory_note_user_team_idx
    ON user_memory_note (user_id, team_id, created_at DESC);

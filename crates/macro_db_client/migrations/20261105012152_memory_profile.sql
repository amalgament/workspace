-- Layer 3 of the memory redesign: a short AI profile of a person (how they
-- write, what they know, what they care about), rebuilt at most once a week
-- from their own recent writing in one team. Kept apart from
-- user_memory_note, which only the person writes.
--
-- Keyed by user and team, so a profile built from one workspace's writing
-- never reaches another's chat. team_id is NULL for a person with no team.
CREATE TABLE IF NOT EXISTS user_memory_profile (
    user_id      TEXT NOT NULL,
    team_id      UUID REFERENCES team(id) ON DELETE CASCADE,
    body         TEXT NOT NULL CHECK (char_length(body) BETWEEN 1 AND 2000),
    -- Characters of the person's writing the profile was built from.
    sample_chars INTEGER NOT NULL CHECK (sample_chars >= 0),
    built_at     TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE UNIQUE INDEX IF NOT EXISTS user_memory_profile_user_team_unique
    ON user_memory_profile (user_id, team_id) NULLS NOT DISTINCT;

-- One rebuild attempt per user and team per period, whatever its outcome, so
-- concurrent chats start one rebuild and a failure waits for the next period.
CREATE TABLE IF NOT EXISTS memory_profile_attempt (
    user_id      TEXT NOT NULL,
    team_id      UUID REFERENCES team(id) ON DELETE CASCADE,
    attempted_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    -- NULL while in flight; then 'built', 'skipped' or 'failed'.
    outcome      TEXT CHECK (outcome IN ('built', 'skipped', 'failed')),
    finished_at  TIMESTAMPTZ
);

CREATE UNIQUE INDEX IF NOT EXISTS memory_profile_attempt_user_team_unique
    ON memory_profile_attempt (user_id, team_id) NULLS NOT DISTINCT;

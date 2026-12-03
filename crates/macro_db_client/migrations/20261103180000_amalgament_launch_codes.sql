-- One-time codes for the Amalgament browser handoff. A code names an already
-- linked Macro user and redeems once, within a minute, and only in the browser
-- holding the launch state it was minted for. Only hashes are stored.
CREATE TABLE amalgament_launch_code (
    code_hash TEXT PRIMARY KEY,
    state_hash TEXT NOT NULL,
    platform_user_id UUID NOT NULL,
    platform_org_id UUID NOT NULL,
    macro_user_id TEXT NOT NULL REFERENCES "User" (id) ON DELETE CASCADE,
    expires_at TIMESTAMPTZ NOT NULL,
    consumed_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX amalgament_launch_code_expires_at ON amalgament_launch_code (expires_at);

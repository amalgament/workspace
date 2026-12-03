-- custom_connection_team_settings: a team's own say over custom connections
-- (owner decision 2026-11-28, "Anyone, admins can limit"). Where the host
-- lets members make custom connections (CUSTOM_CONNECTIONS_FOR_ALL), an
-- owner or admin can turn that off for their team.
--
-- One row per team that changed it; a team with no row keeps the default,
-- members may make connections. Owned by crates/custom_connections.
--
-- Additive: a new, empty table. Creating its foreign key briefly locks
-- "team" against writes (SHARE ROW EXCLUSIVE), bounded by lock_timeout.
-- Undo: roll back the code that reads it first, then DROP TABLE
-- custom_connection_team_settings. That discards every team's choice: once
-- the switch is on again, every team starts with members allowed.
SET LOCAL lock_timeout = '5s';

CREATE TABLE IF NOT EXISTS custom_connection_team_settings (
    team_id uuid PRIMARY KEY REFERENCES team (id) ON DELETE CASCADE,
    -- Whether members who are not owners or admins may make connections.
    members_may_create boolean NOT NULL DEFAULT true,
    -- Who last changed it (a Macro user id), for the record.
    updated_by text NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);

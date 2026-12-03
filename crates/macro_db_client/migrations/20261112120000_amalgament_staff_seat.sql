-- Staff support seats: one Macro user per (staff platform user, organization),
-- on that organization's team only, so a Macro user still belongs to one team
-- (team_user_user_id_unique). Members keep amalgament_user_link; a seat is
-- created only by first arrival for a platform-verified support role.
CREATE TABLE amalgament_staff_seat (
    platform_user_id UUID NOT NULL,
    platform_org_id UUID NOT NULL,
    macro_user_id TEXT NOT NULL UNIQUE REFERENCES "User" (id) ON DELETE RESTRICT,
    linked_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (platform_user_id, platform_org_id)
);

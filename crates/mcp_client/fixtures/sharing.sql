-- One team: the owner, two members and a staff support seat on it; an
-- outsider on another team.
INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES
('019a0000-0000-7000-8000-000000000021', 'mcs-owner', 'owner@example.com', 'mcs-owner'),
('019a0000-0000-7000-8000-000000000022', 'mcs-member', 'member@example.com', 'mcs-member'),
('019a0000-0000-7000-8000-000000000023', 'mcs-second', 'second@example.com', 'mcs-second'),
('019a0000-0000-7000-8000-000000000024', 'mcs-outsider', 'outsider@example.com', 'mcs-outsider'),
('019a0000-0000-7000-8000-000000000025', 'mcs-staff', 'staff@example.com', 'mcs-staff');
INSERT INTO "User" (id, email, macro_user_id) VALUES
('macro|owner@example.com', 'owner@example.com', '019a0000-0000-7000-8000-000000000021'),
('macro|member@example.com', 'member@example.com', '019a0000-0000-7000-8000-000000000022'),
('macro|second@example.com', 'second@example.com', '019a0000-0000-7000-8000-000000000023'),
('macro|outsider@example.com', 'outsider@example.com', '019a0000-0000-7000-8000-000000000024'),
('macro|staff@example.com', 'staff@example.com', '019a0000-0000-7000-8000-000000000025');
INSERT INTO team (id, name, owner_id) VALUES
('019a0000-0000-7000-8000-0000000000c1', 'Sharing team', 'macro|owner@example.com'),
('019a0000-0000-7000-8000-0000000000c2', 'Other team', 'macro|outsider@example.com');
INSERT INTO team_user (user_id, team_id, team_role) VALUES
('macro|owner@example.com', '019a0000-0000-7000-8000-0000000000c1', 'owner'),
('macro|member@example.com', '019a0000-0000-7000-8000-0000000000c1', 'member'),
('macro|second@example.com', '019a0000-0000-7000-8000-0000000000c1', 'member'),
('macro|staff@example.com', '019a0000-0000-7000-8000-0000000000c1', 'member'),
('macro|outsider@example.com', '019a0000-0000-7000-8000-0000000000c2', 'owner');
INSERT INTO amalgament_staff_seat (platform_user_id, platform_org_id, macro_user_id) VALUES
('019a0000-0000-7000-8000-0000000000d1', '019a0000-0000-7000-8000-0000000000d2', 'macro|staff@example.com');

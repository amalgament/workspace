-- One team: the owner (users.sql) and other (other_user.sql) on it, and a
-- staff support seat. Load after users and other_user.
INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES
('019a0000-0000-7000-8000-000000000013', 'pipedream-staff', 'staff@example.com', 'pipedream-staff');
INSERT INTO "User" (id, email, macro_user_id) VALUES
('macro|staff@example.com', 'staff@example.com', '019a0000-0000-7000-8000-000000000013');
INSERT INTO team (id, name, owner_id) VALUES
('019a0000-0000-7000-8000-0000000000a1', 'Sharing team', 'macro|owner@example.com');
INSERT INTO team_user (user_id, team_id, team_role) VALUES
('macro|owner@example.com', '019a0000-0000-7000-8000-0000000000a1', 'owner'),
('macro|other@example.com', '019a0000-0000-7000-8000-0000000000a1', 'member'),
('macro|staff@example.com', '019a0000-0000-7000-8000-0000000000a1', 'member');
INSERT INTO amalgament_staff_seat (platform_user_id, platform_org_id, macro_user_id) VALUES
('019a0000-0000-7000-8000-0000000000b1', '019a0000-0000-7000-8000-0000000000b2', 'macro|staff@example.com');

SET session_replication_role = 'replica';
INSERT INTO "Organization" (id, name, status) VALUES (1, 'Test Organization', 'PILOT') ON CONFLICT DO NOTHING;
INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES
('a1000000-0000-0000-0000-000000000001', 'owner@example.com', 'owner@example.com', 'test-owner'),
('a1000000-0000-0000-0000-000000000002', 'other@example.com', 'other@example.com', 'test-other');
INSERT INTO "User" (id, email, "organizationId", macro_user_id) VALUES
('macro|owner@example.com', 'owner@example.com', 1, 'a1000000-0000-0000-0000-000000000001'),
('macro|other@example.com', 'other@example.com', 1, 'a1000000-0000-0000-0000-000000000002');
INSERT INTO team (id, name, owner_id) VALUES
('a0000000-0000-0000-0000-00000000000a', 'Team A', 'macro|owner@example.com'),
('b0000000-0000-0000-0000-00000000000b', 'Team B', 'macro|other@example.com');
INSERT INTO team_user (team_id, user_id, team_role) VALUES
('a0000000-0000-0000-0000-00000000000a', 'macro|owner@example.com', 'owner'),
('b0000000-0000-0000-0000-00000000000b', 'macro|other@example.com', 'owner');
SET session_replication_role = 'origin';

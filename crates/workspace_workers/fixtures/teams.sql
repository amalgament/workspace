-- Two teams of synthetic people. Alice owns team A and Bob is a member;
-- Sam is a support seat on team A; Carol owns team B.
SET session_replication_role = 'replica';

INSERT INTO "Organization" (id, name, status) VALUES (1, 'Test Organization', 'PILOT') ON CONFLICT DO NOTHING;
INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES
('a1000000-0000-0000-0000-000000000001', 'alice@test.com', 'alice@test.com', 'stripe-alice'),
('a1000000-0000-0000-0000-000000000002', 'bob@test.com', 'bob@test.com', 'stripe-bob'),
('a1000000-0000-0000-0000-000000000003', 'carol@test.com', 'carol@test.com', 'stripe-carol'),
('a1000000-0000-0000-0000-000000000004', 'sam@test.com', 'sam@test.com', 'stripe-sam'),
('a1000000-0000-0000-0000-000000000005', 'dana@test.com', 'dana@test.com', 'stripe-dana');
INSERT INTO "User" (id, email, "organizationId", macro_user_id) VALUES
('macro|alice@test.com', 'alice@test.com', 1, 'a1000000-0000-0000-0000-000000000001'),
('macro|bob@test.com', 'bob@test.com', 1, 'a1000000-0000-0000-0000-000000000002'),
('macro|carol@test.com', 'carol@test.com', 1, 'a1000000-0000-0000-0000-000000000003'),
('macro|sam@test.com', 'sam@test.com', 1, 'a1000000-0000-0000-0000-000000000004'),
('macro|dana@test.com', 'dana@test.com', 1, 'a1000000-0000-0000-0000-000000000005');

INSERT INTO team (id, name, owner_id) VALUES
('a0000000-0000-0000-0000-00000000000a', 'Team A', 'macro|alice@test.com'),
('b0000000-0000-0000-0000-00000000000b', 'Team B', 'macro|carol@test.com');
INSERT INTO team_user (team_id, user_id, team_role) VALUES
('a0000000-0000-0000-0000-00000000000a', 'macro|alice@test.com', 'owner'),
('a0000000-0000-0000-0000-00000000000a', 'macro|bob@test.com', 'member'),
('a0000000-0000-0000-0000-00000000000a', 'macro|sam@test.com', 'member'),
('b0000000-0000-0000-0000-00000000000b', 'macro|carol@test.com', 'owner');

INSERT INTO amalgament_staff_seat (platform_user_id, platform_org_id, macro_user_id) VALUES
('5a000000-0000-0000-0000-000000000001', '5a000000-0000-0000-0000-000000000002', 'macro|sam@test.com');

-- Dana is on no team. Alice owns the intake database (team A); Carol owns
-- another (team B).
INSERT INTO database_entities (database_id, name, user_id) VALUES
('0dbd0000-0000-0000-0000-000000000001', 'Client intake', 'macro|alice@test.com'),
('0dbd0000-0000-0000-0000-000000000009', 'Team B ledger', 'macro|carol@test.com');

SET session_replication_role = 'origin';

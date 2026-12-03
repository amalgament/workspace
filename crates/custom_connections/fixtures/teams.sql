-- Two synthetic teams. Alice owns team A; Carol owns team B.
SET session_replication_role = 'replica';
INSERT INTO "Organization" (id, name, status) VALUES (1, 'Test Organization', 'PILOT') ON CONFLICT DO NOTHING;
INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES
('a1000000-0000-0000-0000-000000000001', 'alice@test.com', 'alice@test.com', 'stripe-alice'),
('a1000000-0000-0000-0000-000000000003', 'carol@test.com', 'carol@test.com', 'stripe-carol');
INSERT INTO "User" (id, email, "organizationId", macro_user_id) VALUES
('macro|alice@test.com', 'alice@test.com', 1, 'a1000000-0000-0000-0000-000000000001'),
('macro|carol@test.com', 'carol@test.com', 1, 'a1000000-0000-0000-0000-000000000003');
INSERT INTO team (id, name, owner_id) VALUES
('a0000000-0000-0000-0000-00000000000a', 'Team A', 'macro|alice@test.com'),
('b0000000-0000-0000-0000-00000000000b', 'Team B', 'macro|carol@test.com');
SET session_replication_role = 'origin';

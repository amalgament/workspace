-- One person who owns posts.
SET session_replication_role = 'replica';

INSERT INTO "Organization" (id, name, status) VALUES (1, 'Test Organization', 'PILOT') ON CONFLICT DO NOTHING;
INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES
('c1000000-0000-0000-0000-000000000001', 'owner@example.com', 'owner@example.com', 'stripe-owner');
INSERT INTO "User" (id, email, "organizationId", macro_user_id) VALUES
('macro|owner@example.com', 'owner@example.com', 1, 'c1000000-0000-0000-0000-000000000001');

SET session_replication_role = 'origin';

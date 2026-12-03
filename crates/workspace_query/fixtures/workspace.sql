-- Two teams. Alice and Bob share team A; Carol is alone in team B.
-- Every record is named for who may see it, so a leak names itself.
SET session_replication_role = 'replica';

INSERT INTO "Organization" (id, name, status) VALUES (1, 'Test Organization', 'PILOT') ON CONFLICT DO NOTHING;
INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES
('a1000000-0000-0000-0000-000000000001', 'alice@test.com', 'alice@test.com', 'stripe-alice'),
('a1000000-0000-0000-0000-000000000002', 'bob@test.com', 'bob@test.com', 'stripe-bob'),
('a1000000-0000-0000-0000-000000000003', 'carol@test.com', 'carol@test.com', 'stripe-carol');
INSERT INTO "User" (id, email, "organizationId", macro_user_id) VALUES
('macro|alice@test.com', 'alice@test.com', 1, 'a1000000-0000-0000-0000-000000000001'),
('macro|bob@test.com', 'bob@test.com', 1, 'a1000000-0000-0000-0000-000000000002'),
('macro|carol@test.com', 'carol@test.com', 1, 'a1000000-0000-0000-0000-000000000003');

INSERT INTO team (id, name, owner_id) VALUES
('a0000000-0000-0000-0000-00000000000a', 'Team A', 'macro|alice@test.com'),
('b0000000-0000-0000-0000-00000000000b', 'Team B', 'macro|carol@test.com');
INSERT INTO team_user (team_id, user_id, team_role) VALUES
('a0000000-0000-0000-0000-00000000000a', 'macro|alice@test.com', 'owner'),
('a0000000-0000-0000-0000-00000000000a', 'macro|bob@test.com', 'member'),
('b0000000-0000-0000-0000-00000000000b', 'macro|carol@test.com', 'owner');

-- Tasks. t1 Alice's own; t2 Bob's, shared with team A; t3 Bob's, private;
-- t4 Carol's, private; t5 Carol's, shared with team B; t6 Alice's, old.
INSERT INTO "Document" (id, name, owner, "fileType", "createdAt", "updatedAt") VALUES
('d0000000-0000-0000-0000-000000000001', 'alice task', 'macro|alice@test.com', 'md', now() - interval '1 day', now() - interval '1 day'),
('d0000000-0000-0000-0000-000000000002', 'team A task', 'macro|bob@test.com', 'md', now() - interval '2 days', now() - interval '2 days'),
('d0000000-0000-0000-0000-000000000003', 'bob private task', 'macro|bob@test.com', 'md', now() - interval '1 day', now() - interval '1 day'),
('d0000000-0000-0000-0000-000000000004', 'carol private task', 'macro|carol@test.com', 'md', now() - interval '1 day', now() - interval '1 day'),
('d0000000-0000-0000-0000-000000000005', 'team B task', 'macro|carol@test.com', 'md', now() - interval '1 day', now() - interval '1 day'),
('d0000000-0000-0000-0000-000000000006', 'alice old task', 'macro|alice@test.com', 'md', now() - interval '90 days', now() - interval '90 days'),
('d0000000-0000-0000-0000-000000000007', 'alice notes', 'macro|alice@test.com', 'md', now() - interval '1 day', now() - interval '1 day');
INSERT INTO "DocumentInstance" ("documentId", sha, "createdAt", "updatedAt")
SELECT id, 'sha-' || id, "createdAt", "updatedAt" FROM "Document";
INSERT INTO document_sub_type (document_id, sub_type) VALUES
('d0000000-0000-0000-0000-000000000001', 'task'),
('d0000000-0000-0000-0000-000000000002', 'task'),
('d0000000-0000-0000-0000-000000000003', 'task'),
('d0000000-0000-0000-0000-000000000004', 'task'),
('d0000000-0000-0000-0000-000000000005', 'task'),
('d0000000-0000-0000-0000-000000000006', 'task');

INSERT INTO entity_access (entity_id, entity_type, source_id, source_type, access_level) VALUES
('d0000000-0000-0000-0000-000000000001', 'document', 'macro|alice@test.com', 'user', 'owner'),
('d0000000-0000-0000-0000-000000000002', 'document', 'macro|bob@test.com', 'user', 'owner'),
('d0000000-0000-0000-0000-000000000002', 'document', 'a0000000-0000-0000-0000-00000000000a', 'team', 'view'),
('d0000000-0000-0000-0000-000000000003', 'document', 'macro|bob@test.com', 'user', 'owner'),
('d0000000-0000-0000-0000-000000000004', 'document', 'macro|carol@test.com', 'user', 'owner'),
('d0000000-0000-0000-0000-000000000005', 'document', 'macro|carol@test.com', 'user', 'owner'),
('d0000000-0000-0000-0000-000000000005', 'document', 'b0000000-0000-0000-0000-00000000000b', 'team', 'view'),
('d0000000-0000-0000-0000-000000000006', 'document', 'macro|alice@test.com', 'user', 'owner'),
('d0000000-0000-0000-0000-000000000007', 'document', 'macro|alice@test.com', 'user', 'owner');

-- Status: Completed on the team A task and Carol's tasks, In Progress on Alice's.
-- Every task is assigned to its owner.
INSERT INTO entity_properties (id, entity_id, entity_type, property_definition_id, values)
SELECT ('e1000000-0000-0000-0000-00000000000' || n)::uuid, ('d0000000-0000-0000-0000-00000000000' || n), 'TASK',
       '00000001-0000-0000-0000-000000000002',
       jsonb_build_object('type', 'SelectOption', 'value', jsonb_build_array(status))
FROM (VALUES
  (1, '00000001-0000-0000-0002-000000000002'),
  (2, '00000001-0000-0000-0002-000000000004'),
  (3, '00000001-0000-0000-0002-000000000004'),
  (4, '00000001-0000-0000-0002-000000000004'),
  (5, '00000001-0000-0000-0002-000000000004'),
  (6, '00000001-0000-0000-0002-000000000002')
) s(n, status);
INSERT INTO entity_properties (id, entity_id, entity_type, property_definition_id, values)
SELECT ('e2000000-0000-0000-0000-00000000000' || n)::uuid, ('d0000000-0000-0000-0000-00000000000' || n), 'TASK',
       '00000001-0000-0000-0000-000000000001',
       jsonb_build_object('type', 'EntityReference', 'value',
         jsonb_build_array(jsonb_build_object('entity_id', owner, 'entity_type', 'USER')))
FROM (VALUES
  (1, 'macro|alice@test.com'),
  (2, 'macro|bob@test.com'),
  (3, 'macro|bob@test.com'),
  (4, 'macro|carol@test.com'),
  (5, 'macro|carol@test.com'),
  (6, 'macro|alice@test.com')
) s(n, owner);

-- Deals: a database Alice owns, shared with team A, and one Carol owns.
-- Columns: Amount (number), Stage (select).
INSERT INTO databases (id) VALUES
('db000000-0000-0000-0000-00000000000a'),
('db000000-0000-0000-0000-00000000000b');
INSERT INTO database_entities (database_id, name, user_id) VALUES
('db000000-0000-0000-0000-00000000000a', 'Team A deals', 'macro|alice@test.com'),
('db000000-0000-0000-0000-00000000000b', 'Team B deals', 'macro|carol@test.com');
INSERT INTO database_tables (id, database_id, name, position) VALUES
('7a000000-0000-0000-0000-00000000000a', 'db000000-0000-0000-0000-00000000000a', 'Deals', '80'),
('7a000000-0000-0000-0000-00000000000b', 'db000000-0000-0000-0000-00000000000b', 'Deals', '80');
INSERT INTO property_definitions (id, database_id, display_name, data_type, is_multi_select) VALUES
('9a000000-0000-0000-0000-0000000000a1', 'db000000-0000-0000-0000-00000000000a', 'Amount', 'NUMBER', false),
('9a000000-0000-0000-0000-0000000000a2', 'db000000-0000-0000-0000-00000000000a', 'Stage', 'SELECT_STRING', false),
('9a000000-0000-0000-0000-0000000000b1', 'db000000-0000-0000-0000-00000000000b', 'Amount', 'NUMBER', false);
INSERT INTO property_options (id, property_definition_id, string_value) VALUES
('0a000000-0000-0000-0000-000000000001', '9a000000-0000-0000-0000-0000000000a2', 'Lead'),
('0a000000-0000-0000-0000-000000000002', '9a000000-0000-0000-0000-0000000000a2', 'Won');
INSERT INTO database_columns (id, table_id, property_definition_id, position) VALUES
('c0000000-0000-0000-0000-0000000000a1', '7a000000-0000-0000-0000-00000000000a', '9a000000-0000-0000-0000-0000000000a1', '80'),
('c0000000-0000-0000-0000-0000000000a2', '7a000000-0000-0000-0000-00000000000a', '9a000000-0000-0000-0000-0000000000a2', '81'),
('c0000000-0000-0000-0000-0000000000b1', '7a000000-0000-0000-0000-00000000000b', '9a000000-0000-0000-0000-0000000000b1', '80');
INSERT INTO database_rows (id, table_id, position) VALUES
('70000000-0000-0000-0000-0000000000a1', '7a000000-0000-0000-0000-00000000000a', '80'),
('70000000-0000-0000-0000-0000000000a2', '7a000000-0000-0000-0000-00000000000a', '81'),
('70000000-0000-0000-0000-0000000000a3', '7a000000-0000-0000-0000-00000000000a', '82'),
('70000000-0000-0000-0000-0000000000b1', '7a000000-0000-0000-0000-00000000000b', '80');
INSERT INTO entity_properties (id, entity_id, entity_type, property_definition_id, values) VALUES
('e3000000-0000-0000-0000-000000000001', '70000000-0000-0000-0000-0000000000a1', 'DATABASE_ROW', '9a000000-0000-0000-0000-0000000000a1', '{"type":"Number","value":100}'),
('e3000000-0000-0000-0000-000000000002', '70000000-0000-0000-0000-0000000000a2', 'DATABASE_ROW', '9a000000-0000-0000-0000-0000000000a1', '{"type":"Number","value":250.5}'),
('e3000000-0000-0000-0000-000000000003', '70000000-0000-0000-0000-0000000000a1', 'DATABASE_ROW', '9a000000-0000-0000-0000-0000000000a2', '{"type":"SelectOption","value":["0a000000-0000-0000-0000-000000000001"]}'),
('e3000000-0000-0000-0000-000000000004', '70000000-0000-0000-0000-0000000000a2', 'DATABASE_ROW', '9a000000-0000-0000-0000-0000000000a2', '{"type":"SelectOption","value":["0a000000-0000-0000-0000-000000000002"]}'),
('e3000000-0000-0000-0000-000000000005', '70000000-0000-0000-0000-0000000000a3', 'DATABASE_ROW', '9a000000-0000-0000-0000-0000000000a2', '{"type":"SelectOption","value":["0a000000-0000-0000-0000-000000000002"]}'),
('e3000000-0000-0000-0000-000000000006', '70000000-0000-0000-0000-0000000000b1', 'DATABASE_ROW', '9a000000-0000-0000-0000-0000000000b1', '{"type":"Number","value":9999}');
INSERT INTO entity_access (entity_id, entity_type, source_id, source_type, access_level) VALUES
('db000000-0000-0000-0000-00000000000a', 'database', 'macro|alice@test.com', 'user', 'owner'),
('db000000-0000-0000-0000-00000000000a', 'database', 'a0000000-0000-0000-0000-00000000000a', 'team', 'view'),
('db000000-0000-0000-0000-00000000000b', 'database', 'macro|carol@test.com', 'user', 'owner');

SET session_replication_role = 'origin';

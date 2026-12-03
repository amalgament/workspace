-- Rows the Soup list tests need on top of
-- crates/entity_access/fixtures/support_full_access.sql (load that first).
--
-- Team A's Bob keeps a document, a chat and a sub-folder in his private
-- folder e1. Team B's Carol has a private folder with one document. Bob and
-- Carol each have a private initiative. Alice has a private task assigned to
-- the listed seat. The listed seat has edited one document of each team.

-- Soup reads a document's version from its newest instance.
INSERT INTO "DocumentInstance" ("documentId", sha) VALUES
    ('a5000000-0000-0000-0000-0000000000d1', 'sha-d1'),
    ('a5000000-0000-0000-0000-0000000000d2', 'sha-d2'),
    ('a5000000-0000-0000-0000-0000000000d3', 'sha-d3'),
    ('a5000000-0000-0000-0000-0000000000d4', 'sha-d4'),
    ('a5000000-0000-0000-0000-0000000000d5', 'sha-d5'),
    ('a5000000-0000-0000-0000-0000000000d6', 'sha-d6'),
    ('a5000000-0000-0000-0000-0000000000d7', 'sha-d7');

-- Inside Bob's private folder.
INSERT INTO "Document" (id, name, owner, "projectId") VALUES
    ('a5000000-0000-0000-0000-0000000001d1', 'Bob folder document', 'macro|sfa-bob@example.com', 'a5000000-0000-0000-0000-0000000000e1');
INSERT INTO "DocumentInstance" ("documentId", sha) VALUES
    ('a5000000-0000-0000-0000-0000000001d1', 'sha-1d1');
INSERT INTO "Chat" (id, name, "userId", "projectId") VALUES
    ('a5000000-0000-0000-0000-0000000001c1', 'Bob folder chat', 'macro|sfa-bob@example.com', 'a5000000-0000-0000-0000-0000000000e1');
INSERT INTO "Project" (id, name, "userId", "parentId") VALUES
    ('a5000000-0000-0000-0000-0000000001e1', 'Bob sub-folder', 'macro|sfa-bob@example.com', 'a5000000-0000-0000-0000-0000000000e1');
INSERT INTO entity_access (entity_id, entity_type, source_id, source_type, access_level) VALUES
    ('a5000000-0000-0000-0000-0000000001d1', 'document', 'macro|sfa-bob@example.com', 'user', 'owner'),
    ('a5000000-0000-0000-0000-0000000001c1', 'chat', 'macro|sfa-bob@example.com', 'user', 'owner'),
    ('a5000000-0000-0000-0000-0000000001e1', 'project', 'macro|sfa-bob@example.com', 'user', 'owner');

-- Carol's private folder, in the other team.
INSERT INTO "Project" (id, name, "userId") VALUES
    ('a5000000-0000-0000-0000-0000000001e9', 'Carol private folder', 'macro|sfa-carol@example.com');
INSERT INTO "Document" (id, name, owner, "projectId") VALUES
    ('a5000000-0000-0000-0000-0000000001d9', 'Carol folder document', 'macro|sfa-carol@example.com', 'a5000000-0000-0000-0000-0000000001e9');
INSERT INTO "DocumentInstance" ("documentId", sha) VALUES
    ('a5000000-0000-0000-0000-0000000001d9', 'sha-1d9');
INSERT INTO entity_access (entity_id, entity_type, source_id, source_type, access_level) VALUES
    ('a5000000-0000-0000-0000-0000000001e9', 'project', 'macro|sfa-carol@example.com', 'user', 'owner'),
    ('a5000000-0000-0000-0000-0000000001d9', 'document', 'macro|sfa-carol@example.com', 'user', 'owner');

-- Private initiatives.
INSERT INTO "SharePermission" (id, "linkShare", "linkShareAccessLevel") VALUES
    ('sfa-initiative-bob', NULL, NULL),
    ('sfa-initiative-carol', NULL, NULL);
INSERT INTO initiative (id, name, owner_user_id, share_permission_id) VALUES
    ('a5000000-0000-0000-0000-000000000101', 'Bob private initiative', 'macro|sfa-bob@example.com', 'sfa-initiative-bob'),
    ('a5000000-0000-0000-0000-000000000102', 'Carol private initiative', 'macro|sfa-carol@example.com', 'sfa-initiative-carol');
INSERT INTO entity_access (entity_id, entity_type, source_id, source_type, access_level) VALUES
    ('a5000000-0000-0000-0000-000000000101', 'initiative', 'macro|sfa-bob@example.com', 'user', 'owner'),
    ('a5000000-0000-0000-0000-000000000102', 'initiative', 'macro|sfa-carol@example.com', 'user', 'owner');

-- Alice's private task, assigned to the listed seat.
INSERT INTO "Document" (id, name, owner) VALUES
    ('a5000000-0000-0000-0000-0000000001d2', 'Alice task for the seat', 'macro|sfa-alice@example.com');
INSERT INTO "DocumentInstance" ("documentId", sha) VALUES
    ('a5000000-0000-0000-0000-0000000001d2', 'sha-1d2');
INSERT INTO document_sub_type (document_id, sub_type) VALUES
    ('a5000000-0000-0000-0000-0000000001d2', 'task');
INSERT INTO entity_access (entity_id, entity_type, source_id, source_type, access_level) VALUES
    ('a5000000-0000-0000-0000-0000000001d2', 'document', 'macro|sfa-alice@example.com', 'user', 'owner');
INSERT INTO entity_properties (id, entity_id, entity_type, property_definition_id, values) VALUES
    ('a5000000-0000-0000-0000-000000000201', 'a5000000-0000-0000-0000-0000000001d2', 'TASK', '00000001-0000-0000-0000-000000000001',
     '{"type": "EntityReference", "value": [{"entity_type": "USER", "entity_id": "macro|sfa-seat-a@example.com"}]}');

-- The listed seat edited Alice's private document and Carol's.
INSERT INTO activity_events (id, actor_id, subject_id, action, entity_type, entity_id, occurred_at) VALUES
    ('a5000000-0000-0000-0000-000000000301', 'macro|sfa-seat-a@example.com', 'macro|sfa-seat-a@example.com', 'edited', 'document', 'a5000000-0000-0000-0000-0000000000d1', '2026-06-01 10:01:00+00'),
    ('a5000000-0000-0000-0000-000000000302', 'macro|sfa-seat-a@example.com', 'macro|sfa-seat-a@example.com', 'edited', 'document', 'a5000000-0000-0000-0000-0000000000d2', '2026-06-01 10:02:00+00');

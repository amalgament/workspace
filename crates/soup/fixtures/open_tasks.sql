-- Fixture for the open-tasks query.
--
-- user-1 is the viewer. Every task below except the four marked OPEN is a
-- trap the query must skip. user-1 belongs to team T and channel X, and has
-- left channel Y.
--
-- Expected, newest change first:
--   T1 open, user-1's own access         (10:05)
--   T2 open, access through team T       (10:04)
--   T3 open, access through channel X    (10:03)
--   T10 open, two assignees, in progress (10:02)

SET session_replication_role = 'replica';

INSERT INTO public."Organization" ("id", "name", "status")
VALUES (1, 'Test Organization', 'PILOT')
ON CONFLICT DO NOTHING;

INSERT INTO public."macro_user" ("id", "username", "email", "stripe_customer_id")
VALUES ('a1111111-1111-1111-1111-111111111111', 'user@test.com', 'user@test.com', 'stripe_id_1'),
       ('a2222222-2222-2222-2222-222222222222', 'user2@test.com', 'user2@test.com', 'stripe_id_2');

INSERT INTO public."User" ("id", "email", "stripeCustomerId", "organizationId", "macro_user_id")
VALUES ('macro|user-1@test.com', 'user@test.com', 'stripe_id_1', 1, 'a1111111-1111-1111-1111-111111111111'),
       ('macro|user-2@test.com', 'user2@test.com', 'stripe_id_2', 1, 'a2222222-2222-2222-2222-222222222222')
ON CONFLICT DO NOTHING;

INSERT INTO public.team ("id", "name", "owner_id")
VALUES ('eeeeeeee-1111-1111-1111-111111111111', 'Team T', 'macro|user-2@test.com');

INSERT INTO public.team_user ("user_id", "team_id", "team_role")
VALUES ('macro|user-1@test.com', 'eeeeeeee-1111-1111-1111-111111111111', 'member');

INSERT INTO public.comms_channels ("id", "channel_type", "owner_id", "created_at", "updated_at")
VALUES ('33333333-aaaa-aaaa-aaaa-aaaaaaaaaaaa', 'private', 'macro|user-2@test.com', '2023-01-07 10:00:00', '2023-01-07 10:00:00'),
       ('33333333-bbbb-bbbb-bbbb-bbbbbbbbbbbb', 'private', 'macro|user-2@test.com', '2023-01-07 11:00:00', '2023-01-07 11:00:00');

INSERT INTO public.comms_channel_participants ("channel_id", "role", "user_id", "joined_at", "left_at")
VALUES ('33333333-aaaa-aaaa-aaaa-aaaaaaaaaaaa', 'member', 'macro|user-1@test.com', '2023-01-07 10:00:00', NULL),
       ('33333333-bbbb-bbbb-bbbb-bbbbbbbbbbbb', 'member', 'macro|user-1@test.com', '2023-01-07 11:00:00', '2024-06-01 00:00:00');

INSERT INTO public."DocumentFamily" ("id", "rootDocumentId")
SELECT n, format('000000%s-7a5c-7a5c-7a5c-000000000000', lpad(n::text, 2, '0'))
FROM generate_series(1, 10) n;

-- ids: 000000NN-7a5c-... for task N (two-digit N).
INSERT INTO public."Document" ("id", "name", "owner", "projectId", "documentFamilyId", "fileType", "createdAt", "updatedAt", "deletedAt")
VALUES ('00000001-7a5c-7a5c-7a5c-000000000000'::text, 'T1 own',            'macro|user-1@test.com', NULL, 1,  'md', '2024-01-01 10:00:00', '2024-01-02 10:05:00', NULL),
       ('00000002-7a5c-7a5c-7a5c-000000000000', 'T2 team',            'macro|user-2@test.com', NULL, 2,  'md', '2024-01-01 10:00:00', '2024-01-02 10:04:00', NULL),
       ('00000003-7a5c-7a5c-7a5c-000000000000', 'T3 channel',         'macro|user-2@test.com', NULL, 3,  'md', '2024-01-01 10:00:00', '2024-01-02 10:03:00', NULL),
       -- Assigned to user-1, but nothing grants user-1 access.
       ('00000004-7a5c-7a5c-7a5c-000000000000', 'T4 not shared',      'macro|user-2@test.com', NULL, 4,  'md', '2024-01-01 10:00:00', '2024-01-02 10:09:00', NULL),
       ('00000005-7a5c-7a5c-7a5c-000000000000', 'T5 completed',       'macro|user-1@test.com', NULL, 5,  'md', '2024-01-01 10:00:00', '2024-01-02 10:08:00', NULL),
       ('00000006-7a5c-7a5c-7a5c-000000000000', 'T6 deleted',         'macro|user-1@test.com', NULL, 6,  'md', '2024-01-01 10:00:00', '2024-01-02 10:07:00', '2024-02-01 00:00:00'),
       ('00000007-7a5c-7a5c-7a5c-000000000000', 'T7 someone else',    'macro|user-1@test.com', NULL, 7,  'md', '2024-01-01 10:00:00', '2024-01-02 10:06:00', NULL),
       -- Carries an Assignees value but is a plain document, not a task.
       ('00000008-7a5c-7a5c-7a5c-000000000000', 'D8 plain document',  'macro|user-1@test.com', NULL, 8,  'md', '2024-01-01 10:00:00', '2024-01-02 10:10:00', NULL),
       -- Shared only through channel Y, which user-1 left.
       ('00000009-7a5c-7a5c-7a5c-000000000000', 'T9 left channel',    'macro|user-2@test.com', NULL, 9,  'md', '2024-01-01 10:00:00', '2024-01-02 10:11:00', NULL),
       ('00000010-7a5c-7a5c-7a5c-000000000000', 'T10 two assignees',  'macro|user-2@test.com', NULL, 10, 'md', '2024-01-01 10:00:00', '2024-01-02 10:02:00', NULL);

INSERT INTO public.document_sub_type (document_id, sub_type)
SELECT format('000000%s-7a5c-7a5c-7a5c-000000000000', lpad(n::text, 2, '0')), 'task'
FROM generate_series(1, 10) n
WHERE n <> 8;

INSERT INTO public.entity_access ("entity_id", "entity_type", "source_id", "source_type", "access_level", "granted_from_project_id")
VALUES ('00000001-7a5c-7a5c-7a5c-000000000000', 'document', 'macro|user-1@test.com', 'user', 'owner', NULL),
       ('00000002-7a5c-7a5c-7a5c-000000000000', 'document', 'eeeeeeee-1111-1111-1111-111111111111', 'team', 'edit', NULL),
       ('00000003-7a5c-7a5c-7a5c-000000000000', 'document', '33333333-aaaa-aaaa-aaaa-aaaaaaaaaaaa', 'channel', 'view', NULL),
       ('00000004-7a5c-7a5c-7a5c-000000000000', 'document', 'macro|user-2@test.com', 'user', 'owner', NULL),
       ('00000005-7a5c-7a5c-7a5c-000000000000', 'document', 'macro|user-1@test.com', 'user', 'owner', NULL),
       ('00000006-7a5c-7a5c-7a5c-000000000000', 'document', 'macro|user-1@test.com', 'user', 'owner', NULL),
       ('00000007-7a5c-7a5c-7a5c-000000000000', 'document', 'macro|user-1@test.com', 'user', 'owner', NULL),
       ('00000008-7a5c-7a5c-7a5c-000000000000', 'document', 'macro|user-1@test.com', 'user', 'owner', NULL),
       ('00000009-7a5c-7a5c-7a5c-000000000000', 'document', '33333333-bbbb-bbbb-bbbb-bbbbbbbbbbbb', 'channel', 'view', NULL),
       ('00000010-7a5c-7a5c-7a5c-000000000000', 'document', 'eeeeeeee-1111-1111-1111-111111111111', 'team', 'edit', NULL);

-- Assignees: user-1 on every row except T7 (user-2 only) and T10 (both).
INSERT INTO public.entity_properties (id, entity_id, entity_type, property_definition_id, values)
SELECT gen_random_uuid(),
       format('000000%s-7a5c-7a5c-7a5c-000000000000', lpad(n::text, 2, '0')),
       CASE WHEN n = 8 THEN 'DOCUMENT' ELSE 'TASK' END::property_entity_type,
       '00000001-0000-0000-0000-000000000001',
       CASE n
           WHEN 7 THEN '{"type": "EntityReference", "value": [{"entity_type": "USER", "entity_id": "macro|user-2@test.com"}]}'
           WHEN 10 THEN '{"type": "EntityReference", "value": [{"entity_type": "USER", "entity_id": "macro|user-2@test.com"}, {"entity_type": "USER", "entity_id": "macro|user-1@test.com"}]}'
           ELSE '{"type": "EntityReference", "value": [{"entity_type": "USER", "entity_id": "macro|user-1@test.com"}]}'
       END::jsonb
FROM generate_series(1, 10) n;

-- Status: T5 completed, T10 in progress; the rest have no status.
INSERT INTO public.entity_properties (id, entity_id, entity_type, property_definition_id, values)
VALUES (gen_random_uuid(), '00000005-7a5c-7a5c-7a5c-000000000000', 'TASK', '00000001-0000-0000-0000-000000000002',
        '{"type": "SelectOption", "value": ["00000001-0000-0000-0002-000000000004"]}'),
       (gen_random_uuid(), '00000010-7a5c-7a5c-7a5c-000000000000', 'TASK', '00000001-0000-0000-0000-000000000002',
        '{"type": "SelectOption", "value": ["00000001-0000-0000-0002-000000000002"]}');

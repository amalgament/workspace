-- Two client teams and their support seats, for the support full access rule.
--
-- Team A: owner alice, member bob, support seat seat-a (listed staff, confirmed
--         just now) and support seat unlisted-a (never confirmed).
-- Team B: owner carol, support seat seat-b (listed staff, confirmed just now).
-- dave belongs to no team.
INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES
    ('a5000000-0000-0000-0000-000000000001', 'sfa-alice', 'sfa-alice@example.com', 'sfa-alice'),
    ('a5000000-0000-0000-0000-000000000002', 'sfa-bob', 'sfa-bob@example.com', 'sfa-bob'),
    ('a5000000-0000-0000-0000-000000000003', 'sfa-carol', 'sfa-carol@example.com', 'sfa-carol'),
    ('a5000000-0000-0000-0000-000000000004', 'sfa-dave', 'sfa-dave@example.com', 'sfa-dave'),
    ('a5000000-0000-0000-0000-000000000005', 'sfa-seat-a', 'sfa-seat-a@example.com', 'sfa-seat-a'),
    ('a5000000-0000-0000-0000-000000000006', 'sfa-unlisted-a', 'sfa-unlisted-a@example.com', 'sfa-unlisted-a'),
    ('a5000000-0000-0000-0000-000000000007', 'sfa-seat-b', 'sfa-seat-b@example.com', 'sfa-seat-b');

INSERT INTO "User" (id, email, macro_user_id) VALUES
    ('macro|sfa-alice@example.com', 'sfa-alice@example.com', 'a5000000-0000-0000-0000-000000000001'),
    ('macro|sfa-bob@example.com', 'sfa-bob@example.com', 'a5000000-0000-0000-0000-000000000002'),
    ('macro|sfa-carol@example.com', 'sfa-carol@example.com', 'a5000000-0000-0000-0000-000000000003'),
    ('macro|sfa-dave@example.com', 'sfa-dave@example.com', 'a5000000-0000-0000-0000-000000000004'),
    ('macro|sfa-seat-a@example.com', 'sfa-seat-a@example.com', 'a5000000-0000-0000-0000-000000000005'),
    ('macro|sfa-unlisted-a@example.com', 'sfa-unlisted-a@example.com', 'a5000000-0000-0000-0000-000000000006'),
    ('macro|sfa-seat-b@example.com', 'sfa-seat-b@example.com', 'a5000000-0000-0000-0000-000000000007');

INSERT INTO team (id, name, owner_id) VALUES
    ('a5000000-0000-0000-0000-00000000000a', 'Team A', 'macro|sfa-alice@example.com'),
    ('a5000000-0000-0000-0000-00000000000b', 'Team B', 'macro|sfa-carol@example.com');

INSERT INTO team_user (team_id, user_id, team_role) VALUES
    ('a5000000-0000-0000-0000-00000000000a', 'macro|sfa-alice@example.com', 'owner'),
    ('a5000000-0000-0000-0000-00000000000a', 'macro|sfa-bob@example.com', 'member'),
    ('a5000000-0000-0000-0000-00000000000a', 'macro|sfa-seat-a@example.com', 'admin'),
    ('a5000000-0000-0000-0000-00000000000a', 'macro|sfa-unlisted-a@example.com', 'admin'),
    ('a5000000-0000-0000-0000-00000000000b', 'macro|sfa-carol@example.com', 'owner'),
    ('a5000000-0000-0000-0000-00000000000b', 'macro|sfa-seat-b@example.com', 'admin');

INSERT INTO amalgament_team_link (platform_org_id, macro_team_id) VALUES
    ('a5000000-0000-0000-0000-0000000000a0', 'a5000000-0000-0000-0000-00000000000a'),
    ('a5000000-0000-0000-0000-0000000000b0', 'a5000000-0000-0000-0000-00000000000b');

INSERT INTO amalgament_staff_seat (platform_user_id, platform_org_id, macro_user_id) VALUES
    ('a5000000-0000-0000-0000-0000000000f1', 'a5000000-0000-0000-0000-0000000000a0', 'macro|sfa-seat-a@example.com'),
    ('a5000000-0000-0000-0000-0000000000f2', 'a5000000-0000-0000-0000-0000000000a0', 'macro|sfa-unlisted-a@example.com'),
    ('a5000000-0000-0000-0000-0000000000f1', 'a5000000-0000-0000-0000-0000000000b0', 'macro|sfa-seat-b@example.com');

INSERT INTO amalgament_support_staff_verdict (macro_user_id, session_seen_at, staff_confirmed_at) VALUES
    ('macro|sfa-seat-a@example.com', NOW(), NOW()),
    ('macro|sfa-unlisted-a@example.com', NOW(), NULL),
    ('macro|sfa-seat-b@example.com', NOW(), NOW());

-- Private documents: nobody but the owner holds a grant.
INSERT INTO "Document" (id, name, owner) VALUES
    ('a5000000-0000-0000-0000-0000000000d1', 'Alice private', 'macro|sfa-alice@example.com'),
    ('a5000000-0000-0000-0000-0000000000d2', 'Carol private', 'macro|sfa-carol@example.com'),
    ('a5000000-0000-0000-0000-0000000000d3', 'Dave private', 'macro|sfa-dave@example.com'),
    ('a5000000-0000-0000-0000-0000000000d4', 'Carol shares with Alice', 'macro|sfa-carol@example.com'),
    ('a5000000-0000-0000-0000-0000000000d5', 'Alice and Carol own', 'macro|sfa-alice@example.com'),
    ('a5000000-0000-0000-0000-0000000000d6', 'Team A owns', 'a5000000-0000-0000-0000-00000000000a');

INSERT INTO entity_access (entity_id, entity_type, source_id, source_type, access_level) VALUES
    ('a5000000-0000-0000-0000-0000000000d1', 'document', 'macro|sfa-alice@example.com', 'user', 'owner'),
    ('a5000000-0000-0000-0000-0000000000d2', 'document', 'macro|sfa-carol@example.com', 'user', 'owner'),
    ('a5000000-0000-0000-0000-0000000000d3', 'document', 'macro|sfa-dave@example.com', 'user', 'owner'),
    ('a5000000-0000-0000-0000-0000000000d4', 'document', 'macro|sfa-carol@example.com', 'user', 'owner'),
    ('a5000000-0000-0000-0000-0000000000d4', 'document', 'macro|sfa-alice@example.com', 'user', 'edit'),
    ('a5000000-0000-0000-0000-0000000000d5', 'document', 'macro|sfa-alice@example.com', 'user', 'owner'),
    ('a5000000-0000-0000-0000-0000000000d5', 'document', 'macro|sfa-carol@example.com', 'user', 'owner'),
    ('a5000000-0000-0000-0000-0000000000d6', 'document', 'a5000000-0000-0000-0000-00000000000a', 'team', 'owner');

-- A private chat and folder of Bob's.
INSERT INTO "Chat" (id, name, "userId") VALUES
    ('a5000000-0000-0000-0000-0000000000c1', 'Bob private chat', 'macro|sfa-bob@example.com');
INSERT INTO "Project" (id, name, "userId") VALUES
    ('a5000000-0000-0000-0000-0000000000e1', 'Bob private folder', 'macro|sfa-bob@example.com');
INSERT INTO entity_access (entity_id, entity_type, source_id, source_type, access_level) VALUES
    ('a5000000-0000-0000-0000-0000000000c1', 'chat', 'macro|sfa-bob@example.com', 'user', 'owner'),
    ('a5000000-0000-0000-0000-0000000000e1', 'project', 'macro|sfa-bob@example.com', 'user', 'owner');

-- A private database of Alice's with one row, and one of Carol's.
INSERT INTO databases (id) VALUES
    ('a5000000-0000-0000-0000-0000000000b1'),
    ('a5000000-0000-0000-0000-0000000000b2');
INSERT INTO database_entities (database_id, name, user_id) VALUES
    ('a5000000-0000-0000-0000-0000000000b1', 'Alice database', 'macro|sfa-alice@example.com'),
    ('a5000000-0000-0000-0000-0000000000b2', 'Carol database', 'macro|sfa-carol@example.com');
INSERT INTO database_tables (id, database_id, name, position) VALUES
    ('a5000000-0000-0000-0000-0000000000b3', 'a5000000-0000-0000-0000-0000000000b1', 'Table', 'a0'),
    ('a5000000-0000-0000-0000-0000000000b4', 'a5000000-0000-0000-0000-0000000000b2', 'Table', 'a0');
INSERT INTO database_rows (id, table_id, position) VALUES
    ('a5000000-0000-0000-0000-0000000000b5', 'a5000000-0000-0000-0000-0000000000b3', 'a0'),
    ('a5000000-0000-0000-0000-0000000000b6', 'a5000000-0000-0000-0000-0000000000b4', 'a0');
INSERT INTO entity_access (entity_id, entity_type, source_id, source_type, access_level) VALUES
    ('a5000000-0000-0000-0000-0000000000b1', 'database', 'macro|sfa-alice@example.com', 'user', 'owner'),
    ('a5000000-0000-0000-0000-0000000000b2', 'database', 'macro|sfa-carol@example.com', 'user', 'owner');

-- Alice's connected mailbox, with one thread.
INSERT INTO email_links (id, macro_id, fusionauth_user_id, email_address, provider) VALUES
    ('a5000000-0000-0000-0000-000000000091', 'macro|sfa-alice@example.com', 'sfa-alice', 'sfa-alice@example.com', 'GMAIL');
INSERT INTO email_threads (id, link_id) VALUES
    ('a5000000-0000-0000-0000-000000000092', 'a5000000-0000-0000-0000-000000000091');

-- Agent sessions of Alice's: an ordinary one, one that belongs to a call, and
-- one that is her private direct conversation with an agent.
INSERT INTO agent_session (id, owner_id, bot_id, model, harness, workspace) VALUES
    ('a5000000-0000-0000-0000-000000000071', 'macro|sfa-alice@example.com', 'a5000000-0000-0000-0000-000000000070', 'model', 'harness', '/workspace'),
    ('a5000000-0000-0000-0000-000000000072', 'macro|sfa-alice@example.com', 'a5000000-0000-0000-0000-000000000070', 'model', 'harness', '/workspace'),
    ('a5000000-0000-0000-0000-000000000073', 'macro|sfa-alice@example.com', 'a5000000-0000-0000-0000-000000000070', 'model', 'harness', '/workspace');
INSERT INTO entity_access (entity_id, entity_type, source_id, source_type, access_level) VALUES
    ('a5000000-0000-0000-0000-000000000071', 'agent_session', 'macro|sfa-alice@example.com', 'user', 'owner'),
    ('a5000000-0000-0000-0000-000000000072', 'agent_session', 'macro|sfa-alice@example.com', 'user', 'owner'),
    ('a5000000-0000-0000-0000-000000000073', 'agent_session', 'macro|sfa-alice@example.com', 'user', 'owner');
INSERT INTO comms_messages (id, parent_entity_type, parent_entity_id, sender_id, content) VALUES
    ('a5000000-0000-0000-0000-000000000074', 'call', 'a5000000-0000-0000-0000-000000000074', 'macro|sfa-alice@example.com', 'Agent invocation');
UPDATE agent_session SET thread_id = 'a5000000-0000-0000-0000-000000000074'
    WHERE id = 'a5000000-0000-0000-0000-000000000072';
INSERT INTO comms_channels (id, channel_type, owner_id) VALUES
    ('a5000000-0000-0000-0000-000000000075', 'direct_message', 'macro|sfa-alice@example.com');
INSERT INTO comms_channel_agents (channel_id, bot_id, kind, user_id) VALUES
    ('a5000000-0000-0000-0000-000000000075', 'a5000000-0000-0000-0000-000000000070', 'direct', 'macro|sfa-alice@example.com');
INSERT INTO agent_conversation_sessions (session_id, channel_id, bot_id) VALUES
    ('a5000000-0000-0000-0000-000000000073', 'a5000000-0000-0000-0000-000000000075', 'a5000000-0000-0000-0000-000000000070');

-- A document of Alice's that was imported from an attachment in her mailbox.
INSERT INTO "Document" (id, name, owner) VALUES
    ('a5000000-0000-0000-0000-0000000000d7', 'Alice mail attachment', 'macro|sfa-alice@example.com');
INSERT INTO entity_access (entity_id, entity_type, source_id, source_type, access_level) VALUES
    ('a5000000-0000-0000-0000-0000000000d7', 'document', 'macro|sfa-alice@example.com', 'user', 'owner');
INSERT INTO email_messages (id, thread_id, link_id) VALUES
    ('a5000000-0000-0000-0000-000000000093', 'a5000000-0000-0000-0000-000000000092', 'a5000000-0000-0000-0000-000000000091');
INSERT INTO email_attachments (id, message_id) VALUES
    ('a5000000-0000-0000-0000-000000000094', 'a5000000-0000-0000-0000-000000000093');
INSERT INTO document_email (document_id, email_attachment_id) VALUES
    ('a5000000-0000-0000-0000-0000000000d7', 'a5000000-0000-0000-0000-000000000094');

-- More sessions of Alice's: one started by a mention in a channel (its
-- originating message sits in the channel), one whose thread hangs off a
-- channel message, one that is a conversation with an agent in a channel,
-- and one started from a comment on her private document.
INSERT INTO agent_session (id, owner_id, bot_id, model, harness, workspace) VALUES
    ('a5000000-0000-0000-0000-000000000076', 'macro|sfa-alice@example.com', 'a5000000-0000-0000-0000-000000000070', 'model', 'harness', '/workspace'),
    ('a5000000-0000-0000-0000-000000000077', 'macro|sfa-alice@example.com', 'a5000000-0000-0000-0000-000000000070', 'model', 'harness', '/workspace'),
    ('a5000000-0000-0000-0000-000000000078', 'macro|sfa-alice@example.com', 'a5000000-0000-0000-0000-000000000070', 'model', 'harness', '/workspace'),
    ('a5000000-0000-0000-0000-000000000079', 'macro|sfa-alice@example.com', 'a5000000-0000-0000-0000-000000000070', 'model', 'harness', '/workspace');
INSERT INTO entity_access (entity_id, entity_type, source_id, source_type, access_level) VALUES
    ('a5000000-0000-0000-0000-000000000076', 'agent_session', 'macro|sfa-alice@example.com', 'user', 'owner'),
    ('a5000000-0000-0000-0000-000000000077', 'agent_session', 'macro|sfa-alice@example.com', 'user', 'owner'),
    ('a5000000-0000-0000-0000-000000000078', 'agent_session', 'macro|sfa-alice@example.com', 'user', 'owner'),
    ('a5000000-0000-0000-0000-000000000079', 'agent_session', 'macro|sfa-alice@example.com', 'user', 'owner');
INSERT INTO comms_channels (id, channel_type, owner_id) VALUES
    ('a5000000-0000-0000-0000-00000000007a', 'private', 'macro|sfa-alice@example.com');
INSERT INTO comms_messages (id, parent_entity_type, parent_entity_id, sender_id, content) VALUES
    ('a5000000-0000-0000-0000-00000000007b', 'channel', 'a5000000-0000-0000-0000-00000000007a', 'macro|sfa-alice@example.com', 'Mention'),
    ('a5000000-0000-0000-0000-00000000007c', 'channel', 'a5000000-0000-0000-0000-00000000007a', 'macro|sfa-alice@example.com', 'Thread root');
INSERT INTO comms_messages (id, parent_entity_type, parent_entity_id, sender_id, content) VALUES
    ('a5000000-0000-0000-0000-00000000007d', 'document', 'a5000000-0000-0000-0000-0000000000d1', 'macro|sfa-alice@example.com', 'Comment');
UPDATE agent_session SET originating_message_id = 'a5000000-0000-0000-0000-00000000007b'
    WHERE id = 'a5000000-0000-0000-0000-000000000076';
UPDATE agent_session SET thread_id = 'a5000000-0000-0000-0000-00000000007c'
    WHERE id = 'a5000000-0000-0000-0000-000000000077';
INSERT INTO comms_channel_agents (channel_id, bot_id, kind) VALUES
    ('a5000000-0000-0000-0000-00000000007a', 'a5000000-0000-0000-0000-000000000070', 'member');
INSERT INTO agent_conversation_sessions (session_id, channel_id, bot_id) VALUES
    ('a5000000-0000-0000-0000-000000000078', 'a5000000-0000-0000-0000-00000000007a', 'a5000000-0000-0000-0000-000000000070');
UPDATE agent_session SET thread_id = 'a5000000-0000-0000-0000-00000000007d'
    WHERE id = 'a5000000-0000-0000-0000-000000000079';

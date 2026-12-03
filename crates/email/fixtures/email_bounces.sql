-- Fixture for bounce handling (outbound/bounce_pg): a person on a team, their
-- inbox, a message they sent to two people, and an NDR answering it.
INSERT INTO macro_user (id, username, email, stripe_customer_id)
VALUES ('0b000000-0000-0000-0000-000000000001', 'bounce-owner@test.com', 'bounce-owner@test.com', 'cus_bounce');
INSERT INTO "User" (id, email, macro_user_id)
VALUES ('macro|bounce-owner@test.com', 'bounce-owner@test.com', '0b000000-0000-0000-0000-000000000001');
INSERT INTO team (id, name, owner_id)
VALUES ('0b000000-0000-0000-0000-0000000000aa', 'bounces', 'macro|bounce-owner@test.com');
INSERT INTO team_user (user_id, team_id, team_role)
VALUES ('macro|bounce-owner@test.com', '0b000000-0000-0000-0000-0000000000aa', 'member');

INSERT INTO email_links (id, macro_id, fusionauth_user_id, email_address, provider, is_sync_active, created_at, updated_at)
VALUES ('0b000000-0000-0000-0000-00000000001a', 'macro|bounce-owner@test.com', 'fa-bounce', 'bounce-owner@test.com', 'GMAIL', true, NOW(), NOW());

INSERT INTO email_contacts (id, link_id, email_address, name, created_at, updated_at)
VALUES
    ('0b000000-0000-0000-0000-0000000000c1', '0b000000-0000-0000-0000-00000000001a', 'bounce-owner@test.com', 'Owner', NOW(), NOW()),
    ('0b000000-0000-0000-0000-0000000000c2', '0b000000-0000-0000-0000-00000000001a', 'lead@example.com', 'Lead', NOW(), NOW()),
    ('0b000000-0000-0000-0000-0000000000c3', '0b000000-0000-0000-0000-00000000001a', 'other@example.com', NULL, NOW(), NOW()),
    ('0b000000-0000-0000-0000-0000000000c4', '0b000000-0000-0000-0000-00000000001a', 'microsoftexchange329e71ec88ae4615bbc36ab6ce41109e@test.com', 'Microsoft Outlook', NOW(), NOW());

INSERT INTO email_threads (id, provider_id, link_id, inbox_visible, is_read, created_at, updated_at)
VALUES ('0b000000-0000-0000-0000-0000000000f1', 'conversation-1', '0b000000-0000-0000-0000-00000000001a', true, false, NOW(), NOW());

-- The sent message, to lead and other, with its Message-ID stored bracketed.
INSERT INTO email_messages (id, provider_id, thread_id, provider_thread_id, link_id, from_contact_id, subject, is_read, is_sent, is_draft, has_attachments, sent_at, global_id, created_at, updated_at)
VALUES ('0b000000-0000-0000-0000-0000000000e1', 'sent-1', '0b000000-0000-0000-0000-0000000000f1', 'conversation-1', '0b000000-0000-0000-0000-00000000001a',
        '0b000000-0000-0000-0000-0000000000c1', 'Your rate quote', true, true, false, false, '2026-12-01 16:12:09+00',
        '<SN6PR04MB1234ABCD@SN6PR04MB1234.namprd04.prod.outlook.com>', NOW(), NOW());
INSERT INTO email_message_recipients (message_id, contact_id, recipient_type)
VALUES
    ('0b000000-0000-0000-0000-0000000000e1', '0b000000-0000-0000-0000-0000000000c2', 'TO'),
    ('0b000000-0000-0000-0000-0000000000e1', '0b000000-0000-0000-0000-0000000000c3', 'CC');

-- The NDR, in the same conversation. Its body is set by the test.
INSERT INTO email_messages (id, provider_id, thread_id, provider_thread_id, link_id, from_contact_id, subject, is_read, is_sent, is_draft, has_attachments, created_at, updated_at)
VALUES ('0b000000-0000-0000-0000-0000000000e2', 'ndr-1', '0b000000-0000-0000-0000-0000000000f1', 'conversation-1', '0b000000-0000-0000-0000-00000000001a',
        '0b000000-0000-0000-0000-0000000000c4', 'Undeliverable: Your rate quote', false, false, false, false, NOW(), NOW());

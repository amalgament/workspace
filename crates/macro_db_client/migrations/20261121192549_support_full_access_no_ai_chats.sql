-- Support full access no longer reaches AI chats. An agent session or a
-- chat is a person's private conversation with the AI, like a direct
-- message, so the rule leaves both closed, as it leaves mail, channels and
-- calls. Every reader of the rule (single checks, lists, search) asks
-- `support_full_access_kinds()`, so replacing it closes them all at once.
--
-- Compatible with the deployed services: they ask the same functions and
-- get nothing for the two kinds.
SET LOCAL lock_timeout = '5s';

-- The kinds the rule reaches. Mail threads, calendar events, calls, channels,
-- outside chats, reminders, chats and agent sessions are deliberately absent:
-- the rule never opens a connected mailbox, a conversation, or an AI chat.
CREATE OR REPLACE FUNCTION support_full_access_kinds() RETURNS text[]
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
    SELECT ARRAY[
        'document', 'project', 'initiative',
        'crm_pipeline', 'dashboard', 'app', 'worker', 'code_project',
        'database', 'database_row', 'form', 'scheduled_action'
    ]
$$;

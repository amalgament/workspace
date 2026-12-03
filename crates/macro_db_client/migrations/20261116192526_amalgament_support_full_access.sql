-- Support full access. A support seat that the platform confirms belongs to
-- listed staff gets access to everything its own linked team owns, and
-- nothing else, at the level `amalgament_support_settings` names. This migration holds the whole rule as SQL so every
-- reader (single checks, lists, search) asks the same question:
--
--   support_full_access_level()                       how much the rule gives
--   support_full_access_team(viewer)                  who may use the rule
--   support_full_access_entity_in_team(type, id, team) what a team owns
--   support_full_access_excluded(type, id)             what is never reached
--   support_full_access_covers(viewer, type, id)       one entity
--   support_full_access_entities(viewer, type)         every entity of a kind
--   support_full_access_record(viewer, type, id, act)  the audit row
--
-- Additive only: one defaulted column, three new tables, new functions.
SET LOCAL lock_timeout = '5s';

-- The team's own switch. On unless the team's owner turns it off.
ALTER TABLE team
    ADD COLUMN support_full_access BOOLEAN NOT NULL DEFAULT TRUE;

-- How much the rule gives, for every team: `owner` (delete, share and change
-- ownership too) or `edit` (open and change, nothing owner-only). One row,
-- read live, so changing it needs no deploy. A missing row reads as `edit`.
CREATE TABLE amalgament_support_settings (
    singleton BOOLEAN PRIMARY KEY DEFAULT TRUE CHECK (singleton),
    access_level "AccessLevel" NOT NULL DEFAULT 'owner'
        CHECK (access_level IN ('owner', 'edit')),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

INSERT INTO amalgament_support_settings (singleton, access_level) VALUES (TRUE, 'owner');

CREATE FUNCTION support_full_access_level() RETURNS "AccessLevel"
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT COALESCE(
        (SELECT settings.access_level FROM amalgament_support_settings settings),
        'edit'::"AccessLevel")
$$;

-- The platform's latest word on a seat. `staff_confirmed_at` is set only when
-- the platform answered "listed staff"; any other answer, or no answer,
-- clears it. The rule trusts it for five minutes, so a missed refresh ends
-- the access on its own. `session_seen_at` is the last time the seat's
-- session was confirmed, which bounds which seats are worth re-asking about.
-- `asked_at` is when the platform was asked for the stored answer: an answer
-- asked for earlier than the stored one is never written, so a slow "listed"
-- cannot overwrite a newer "not listed".
CREATE TABLE amalgament_support_staff_verdict (
    macro_user_id TEXT PRIMARY KEY
        REFERENCES amalgament_staff_seat (macro_user_id) ON DELETE CASCADE,
    session_seen_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    asked_at TIMESTAMPTZ,
    staff_confirmed_at TIMESTAMPTZ
);

-- One row per (seat, entity, action, outcome, hour) the rule granted or
-- refused: a request refused and then allowed in the same hour keeps both.
-- Append-only. Retention: rows are kept for at least two years; the triggers
-- below refuse any earlier delete, every update and every truncate. No
-- foreign keys, so the record outlives the seat, the team and the entity it
-- names.
--
-- Actions: `read` and `edit` are access the rule gave to one entity. `list`
-- and `search` are a listing of everything of one kind the rule gives; their
-- `entity_id` is the team's id. `delete`, `permanent_delete`, `share` and
-- `owner_change` are owner-only requests (a delete, a permanent delete, a
-- sharing change, and any other owner-only change such as ownership or
-- restore). `answer` is an attempt to answer an agent's permission request
-- in someone else's session. `allowed` says whether the rule's level let the
-- request through; `detail` is the request's method and path, which carry
-- ids but never names or content.
CREATE TABLE amalgament_support_access_audit (
    macro_user_id TEXT NOT NULL,
    platform_user_id UUID NOT NULL,
    team_id UUID NOT NULL,
    entity_type TEXT NOT NULL,
    entity_id UUID NOT NULL,
    action TEXT NOT NULL CHECK (action IN (
        'read', 'edit', 'list', 'search',
        'delete', 'permanent_delete', 'share', 'owner_change', 'answer'
    )),
    allowed BOOLEAN NOT NULL DEFAULT TRUE,
    detail TEXT CHECK (char_length(detail) <= 300),
    hour_bucket TIMESTAMPTZ NOT NULL,
    occurred_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (macro_user_id, entity_type, entity_id, action, allowed, hour_bucket)
);

CREATE INDEX amalgament_support_access_audit_team_time
    ON amalgament_support_access_audit (team_id, occurred_at);

COMMENT ON TABLE amalgament_support_access_audit IS
    'What a support seat did, or was refused, under the support full access rule: who, team, entity, action, when. One row per seat, entity, action and hour. Append-only; rows are kept at least two years and may only be deleted after that. Never truncated.';

CREATE FUNCTION amalgament_support_access_audit_append_only() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' AND OLD.occurred_at < NOW() - INTERVAL '2 years' THEN
        RETURN OLD;
    END IF;
    RAISE EXCEPTION 'the support access audit is append-only';
END;
$$;

CREATE TRIGGER amalgament_support_access_audit_append_only
    BEFORE UPDATE OR DELETE ON amalgament_support_access_audit
    FOR EACH ROW EXECUTE FUNCTION amalgament_support_access_audit_append_only();

CREATE FUNCTION amalgament_support_access_audit_no_truncate() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'the support access audit is append-only';
END;
$$;

CREATE TRIGGER amalgament_support_access_audit_no_truncate
    BEFORE TRUNCATE ON amalgament_support_access_audit
    FOR EACH STATEMENT EXECUTE FUNCTION amalgament_support_access_audit_no_truncate();

-- The team a viewer has support full access to, or NULL. Every condition is
-- required: a support seat, on its organization's linked team and on no other
-- team, confirmed as listed staff within the last five minutes, in a team
-- that has not turned the switch off.
CREATE FUNCTION support_full_access_team(viewer text) RETURNS uuid
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT link.macro_team_id
    FROM amalgament_staff_seat seat
    JOIN amalgament_team_link link ON link.platform_org_id = seat.platform_org_id
    JOIN team ON team.id = link.macro_team_id AND team.support_full_access
    JOIN amalgament_support_staff_verdict verdict
      ON verdict.macro_user_id = seat.macro_user_id
     AND verdict.staff_confirmed_at > NOW() - INTERVAL '5 minutes'
    WHERE seat.macro_user_id = viewer
      AND EXISTS (
          SELECT 1 FROM team_user member
          WHERE member.user_id = viewer AND member.team_id = link.macro_team_id
      )
      AND NOT EXISTS (
          SELECT 1 FROM team_user member
          WHERE member.user_id = viewer AND member.team_id <> link.macro_team_id
      )
$$;

-- Whether an entity belongs to `target_team` and to nobody else. An entity's
-- owners are its owner-level grants to people, bots and teams (a channel is
-- an audience, never an owner). A person's team is their team membership, so
-- a private item belongs to its owner's team. Every owner must resolve to
-- exactly this one team: an owner on another team as well, on a different
-- team, or on no team refuses the entity.
CREATE FUNCTION support_full_access_entity_in_team(
    target_type text,
    target_id uuid,
    target_team uuid
) RETURNS boolean
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT target_team IS NOT NULL
       AND EXISTS (
           SELECT 1 FROM entity_access owner_grant
           WHERE owner_grant.entity_id = target_id
             AND owner_grant.entity_type = target_type
             AND owner_grant.access_level = 'owner'
             AND owner_grant.source_type <> 'channel'
       )
       AND NOT EXISTS (
           SELECT 1 FROM entity_access owner_grant
           WHERE owner_grant.entity_id = target_id
             AND owner_grant.entity_type = target_type
             AND owner_grant.access_level = 'owner'
             AND owner_grant.source_type <> 'channel'
             AND NOT COALESCE((
                 SELECT COUNT(*) = 1 AND BOOL_AND(owned_by.team_id = target_team)
                 FROM owner_team(owner_grant.source_id) owned_by
             ), FALSE)
       )
$$;

-- The kinds the rule reaches. Mail threads, calendar events, calls, channels,
-- outside chats and reminders are deliberately absent: the rule never opens
-- a connected mailbox or a conversation.
CREATE FUNCTION support_full_access_kinds() RETURNS text[]
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
    SELECT ARRAY[
        'document', 'chat', 'project', 'agent_session', 'initiative',
        'crm_pipeline', 'dashboard', 'app', 'worker', 'code_project',
        'database', 'database_row', 'form', 'scheduled_action'
    ]
$$;

-- What the rule never reaches even inside the team, because it is someone's
-- conversation or their mail under another name: an agent session started
-- from a message anywhere but on a document or an initiative (a channel, a
-- direct message, a call, a CRM record's thread), an agent session that is a
-- conversation with an agent in a channel or a direct message, and a
-- document imported from an email attachment.
CREATE FUNCTION support_full_access_excluded(target_type text, target_id uuid)
RETURNS boolean
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT CASE target_type
        WHEN 'agent_session' THEN
            EXISTS (
                SELECT 1
                FROM agent_session session
                JOIN comms_messages message
                  ON message.id IN (session.thread_id, session.originating_message_id)
                WHERE session.id = target_id
                  AND message.parent_entity_type NOT IN ('document', 'initiative')
            )
            OR EXISTS (
                SELECT 1
                FROM agent_conversation_sessions conversation
                WHERE conversation.session_id = target_id
            )
        WHEN 'document' THEN
            EXISTS (
                SELECT 1 FROM document_email imported
                WHERE imported.document_id = target_id::text
            )
        ELSE FALSE
    END
$$;

-- Whether the rule gives `viewer` one entity. A database row belongs to its
-- database.
CREATE FUNCTION support_full_access_covers(
    viewer text,
    target_type text,
    target_id uuid
) RETURNS boolean
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT COALESCE((
        SELECT CASE
            WHEN target_type = 'database_row' THEN (
                SELECT support_full_access_entity_in_team(
                    'database', database_table.database_id, viewer_team.id)
                FROM database_rows database_row
                JOIN database_tables database_table
                  ON database_table.id = database_row.table_id
                WHERE database_row.id = target_id
            )
            ELSE support_full_access_entity_in_team(
                target_type, target_id, viewer_team.id)
        END
        FROM (SELECT support_full_access_team(viewer) AS id) viewer_team
        WHERE viewer_team.id IS NOT NULL
          AND target_type = ANY(support_full_access_kinds())
          AND NOT support_full_access_excluded(target_type, target_id)
    ), FALSE)
$$;

-- Every entity of one kind the rule gives `viewer`, for lists and search.
-- Rows are reached through their database, so this never lists them.
-- Procedural on purpose: nearly every caller is not a support seat, and for
-- them this must cost one seat lookup and never touch entity_access,
-- whatever plan the surrounding query gets.
CREATE FUNCTION support_full_access_entities(viewer text, target_type text)
RETURNS SETOF uuid
LANGUAGE plpgsql STABLE PARALLEL SAFE AS $$
DECLARE
    viewer_team uuid := support_full_access_team(viewer);
BEGIN
    IF viewer_team IS NULL
       OR target_type = 'database_row'
       OR NOT (target_type = ANY(support_full_access_kinds())) THEN
        RETURN;
    END IF;
    RETURN QUERY
    SELECT DISTINCT owner_grant.entity_id
    FROM entity_access owner_grant
    WHERE owner_grant.source_id = ANY(ARRAY(
              SELECT viewer_team::text
              UNION ALL
              SELECT member.user_id FROM team_user member
              WHERE member.team_id = viewer_team
              UNION ALL
              SELECT 'bot|' || bot.id::text FROM bots bot
              WHERE bot.team_id = viewer_team
          ))
      AND owner_grant.entity_type = target_type
      AND owner_grant.access_level = 'owner'
      AND owner_grant.source_type <> 'channel'
      AND NOT support_full_access_excluded(target_type, owner_grant.entity_id)
      AND support_full_access_entity_in_team(
          target_type, owner_grant.entity_id, viewer_team);
END;
$$;

-- Write the audit row for something a seat did or was refused: one row per
-- seat, entity, action and hour. `target_id` NULL names the team itself, for
-- a list or a search. Answers whether `viewer` is a support seat with access
-- right now; nothing is written for anyone else.
CREATE FUNCTION support_full_access_record(
    viewer text,
    target_type text,
    target_id uuid,
    recorded_action text,
    was_allowed boolean,
    request_detail text
) RETURNS boolean
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    viewer_team uuid := support_full_access_team(viewer);
BEGIN
    IF viewer_team IS NULL THEN
        RETURN FALSE;
    END IF;
    INSERT INTO amalgament_support_access_audit
        (macro_user_id, platform_user_id, team_id, entity_type, entity_id,
         action, allowed, detail, hour_bucket)
    SELECT seat.macro_user_id, seat.platform_user_id, viewer_team, target_type,
           COALESCE(target_id, viewer_team), recorded_action, was_allowed,
           left(request_detail, 300), date_trunc('hour', NOW())
    FROM amalgament_staff_seat seat
    WHERE seat.macro_user_id = viewer
    ON CONFLICT DO NOTHING;
    RETURN TRUE;
END;
$$;

-- The same, for something the rule allowed with nothing more to say.
CREATE FUNCTION support_full_access_record(
    viewer text,
    target_type text,
    target_id uuid,
    recorded_action text
) RETURNS boolean
LANGUAGE sql VOLATILE AS $$
    SELECT support_full_access_record(
        viewer, target_type, target_id, recorded_action, TRUE, NULL)
$$;

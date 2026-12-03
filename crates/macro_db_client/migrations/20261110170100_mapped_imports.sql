-- Imports from any connected app through an approved field mapping. The
-- ledger records each copied record under source `composio:<toolkit>` with
-- kind `mapped_record` and initiator `mapping`, so a re-run adds only new
-- records. `import_mapped_run` holds one proposed mapping, the person's
-- approval (its review), and the copier's progress, per-resource cursors
-- included, so a copy resumes where it stopped.
--
-- Each check is the full union of every source and kind so far, including
-- GoHighLevel (`gohighlevel_import_source`), so either migration can land
-- first without dropping the other's values.
--
-- Additive: the checks widen NOT VALID (validated by
-- validate_mapped_imports), and code deployed before this change never
-- writes the new values.
SET LOCAL lock_timeout = '5s';

ALTER TABLE import_entity DROP CONSTRAINT import_entity_source_check;
ALTER TABLE import_entity ADD CONSTRAINT import_entity_source_check
    CHECK (
        source IN (
            'linear', 'notion', 'slack', 'jira',
            'hubspot', 'pipedrive', 'attio', 'salesforce', 'close', 'gohighlevel',
            'asana', 'trello', 'clickup', 'github', 'todoist', 'monday'
        )
        OR source ~ '^composio:[a-z0-9_-]{1,64}$'
    ) NOT VALID;

ALTER TABLE import_entity DROP CONSTRAINT import_entity_kind_check;
ALTER TABLE import_entity ADD CONSTRAINT import_entity_kind_check CHECK (
    kind IS NULL
    OR (source = 'linear' AND kind IN ('issue', 'project', 'document'))
    OR (source = 'notion' AND kind IN ('page', 'database', 'data_source', 'row'))
    OR (source = 'slack' AND kind = 'channel')
    OR (source = 'jira' AND kind IN ('jira_issue', 'jira_project', 'jira_epic'))
    OR (source IN ('hubspot', 'pipedrive', 'attio', 'salesforce', 'close', 'gohighlevel')
        AND kind IN ('crm_pipeline', 'crm_company', 'crm_contact', 'crm_deal'))
    OR (source IN ('asana', 'trello', 'clickup', 'github', 'todoist', 'monday')
        AND kind IN ('task', 'task_group'))
    OR (source LIKE 'composio:%' AND kind = 'mapped_record')
) NOT VALID;

ALTER TABLE import_entity DROP CONSTRAINT import_entity_initiator_check;
ALTER TABLE import_entity ADD CONSTRAINT import_entity_initiator_check
    CHECK (initiator IN ('onboarding', 'chat', 'archive', 'manual', 'one_click', 'mapping'))
    NOT VALID;

CREATE TABLE import_mapped_run (
    id               UUID PRIMARY KEY,
    user_id          TEXT NOT NULL,
    toolkit          TEXT NOT NULL CHECK (toolkit ~ '^[a-z0-9_-]{1,64}$'),
    status           TEXT NOT NULL
        CHECK (status IN ('proposed', 'copying', 'completed', 'failed', 'dismissed')),
    -- The validated mapping and each resource's paging, fixed once proposed.
    plan             JSONB NOT NULL,
    -- Records and Composio calls each resource is expected to take.
    estimate         JSONB NOT NULL,
    -- Per resource: cursor, counts, container ids, done.
    progress         JSONB NOT NULL DEFAULT '[]',
    review_id        UUID REFERENCES agent_session_review (id) ON DELETE SET NULL,
    root_folder_id   UUID,
    error            TEXT,
    lease_owner      UUID,
    lease_expires_at TIMESTAMPTZ,
    adoptions        SMALLINT NOT NULL DEFAULT 0,
    created_at       TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at       TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX import_mapped_run_user_idx ON import_mapped_run (user_id, created_at DESC);

-- One copy at a time per app and person.
CREATE UNIQUE INDEX import_mapped_run_copying_key
    ON import_mapped_run (user_id, toolkit)
    WHERE status = 'copying';

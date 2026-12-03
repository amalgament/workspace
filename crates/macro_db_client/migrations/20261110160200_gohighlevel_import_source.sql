-- GoHighLevel imports in one click as a CRM source, like HubSpot and Close.
-- Widen the source checks, and the CRM sources' kind clause, to every
-- source the importer knows.
--
-- The import_entity checks are the same union as mapped_imports
-- (20261110170100): they also allow `composio:<toolkit>` sources with kind
-- `mapped_record`, so whichever of the two migrations runs last keeps the
-- other's values. import_run and import_one_click_run take no composio
-- sources (mapped imports have their own run table).
--
-- Additive: the checks widen NOT VALID (validated by
-- validate_gohighlevel_import_source), and code deployed before this change
-- never writes the new value.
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

ALTER TABLE import_run DROP CONSTRAINT import_run_source_check;
ALTER TABLE import_run ADD CONSTRAINT import_run_source_check
    CHECK (source IN (
        'linear', 'notion', 'slack', 'jira',
        'hubspot', 'pipedrive', 'attio', 'salesforce', 'close', 'gohighlevel',
        'asana', 'trello', 'clickup', 'github', 'todoist', 'monday'
    )) NOT VALID;

ALTER TABLE import_one_click_run DROP CONSTRAINT import_one_click_run_source_check;
ALTER TABLE import_one_click_run ADD CONSTRAINT import_one_click_run_source_check
    CHECK (source IN (
        'notion', 'linear', 'jira',
        'hubspot', 'pipedrive', 'attio', 'salesforce', 'close', 'gohighlevel',
        'asana', 'trello', 'clickup', 'github', 'todoist', 'monday'
    )) NOT VALID;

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

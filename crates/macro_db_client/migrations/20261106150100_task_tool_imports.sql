-- Task tools (Asana, Trello, ClickUp, GitHub, Todoist, monday.com) import in
-- one click through the tracker importer, like Linear and Jira. Widen the
-- source checks to every source the importer knows, including the CRM
-- sources added alongside, so either migration can land first. Task-tool
-- rows use two shared kinds; the row's source says which tool.
--
-- Additive: the checks widen NOT VALID (validated by
-- validate_task_tool_imports), and code deployed before this change never
-- writes the new values.
SET LOCAL lock_timeout = '5s';

ALTER TABLE import_entity DROP CONSTRAINT import_entity_source_check;
ALTER TABLE import_entity ADD CONSTRAINT import_entity_source_check
    CHECK (source IN (
        'linear', 'notion', 'slack', 'jira',
        'hubspot', 'pipedrive', 'attio', 'salesforce', 'close',
        'asana', 'trello', 'clickup', 'github', 'todoist', 'monday'
    )) NOT VALID;

ALTER TABLE import_run DROP CONSTRAINT import_run_source_check;
ALTER TABLE import_run ADD CONSTRAINT import_run_source_check
    CHECK (source IN (
        'linear', 'notion', 'slack', 'jira',
        'hubspot', 'pipedrive', 'attio', 'salesforce', 'close',
        'asana', 'trello', 'clickup', 'github', 'todoist', 'monday'
    )) NOT VALID;

ALTER TABLE import_one_click_run DROP CONSTRAINT import_one_click_run_source_check;
ALTER TABLE import_one_click_run ADD CONSTRAINT import_one_click_run_source_check
    CHECK (source IN (
        'notion', 'linear', 'jira',
        'hubspot', 'pipedrive', 'attio', 'salesforce', 'close',
        'asana', 'trello', 'clickup', 'github', 'todoist', 'monday'
    )) NOT VALID;

-- This runs after crm_import_sources, so it carries the CRM sources' kind
-- clause as well as the task tools' one.
ALTER TABLE import_entity DROP CONSTRAINT import_entity_kind_check;
ALTER TABLE import_entity ADD CONSTRAINT import_entity_kind_check CHECK (
    kind IS NULL
    OR (source = 'linear' AND kind IN ('issue', 'project', 'document'))
    OR (source = 'notion' AND kind IN ('page', 'database', 'data_source', 'row'))
    OR (source = 'slack' AND kind = 'channel')
    OR (source = 'jira' AND kind IN ('jira_issue', 'jira_project', 'jira_epic'))
    OR (source IN ('hubspot', 'pipedrive', 'attio', 'salesforce', 'close')
        AND kind IN ('crm_pipeline', 'crm_company', 'crm_contact', 'crm_deal'))
    OR (source IN ('asana', 'trello', 'clickup', 'github', 'todoist', 'monday')
        AND kind IN ('task', 'task_group'))
) NOT VALID;

-- One-click CRM imports: HubSpot, Pipedrive, Attio, Salesforce and Close
-- records copied into the team's CRM. Their ledger rows are pipelines (and
-- the record lists holding companies' and contacts' own fields), companies,
-- contacts and deals.
--
-- Additive: the checks widen NOT VALID (validated by the next migration),
-- and code deployed before this change never writes the new values.
SET LOCAL lock_timeout = '5s';

ALTER TABLE import_entity DROP CONSTRAINT import_entity_source_check;
ALTER TABLE import_entity ADD CONSTRAINT import_entity_source_check
    CHECK (source IN (
        'linear', 'notion', 'slack', 'jira',
        'hubspot', 'pipedrive', 'attio', 'salesforce', 'close'
    )) NOT VALID;

ALTER TABLE import_run DROP CONSTRAINT import_run_source_check;
ALTER TABLE import_run ADD CONSTRAINT import_run_source_check
    CHECK (source IN (
        'linear', 'notion', 'slack', 'jira',
        'hubspot', 'pipedrive', 'attio', 'salesforce', 'close'
    )) NOT VALID;

ALTER TABLE import_entity DROP CONSTRAINT import_entity_kind_check;
ALTER TABLE import_entity ADD CONSTRAINT import_entity_kind_check CHECK (
    kind IS NULL
    OR (source = 'linear' AND kind IN ('issue', 'project', 'document'))
    OR (source = 'notion' AND kind IN ('page', 'database', 'data_source', 'row'))
    OR (source = 'slack' AND kind = 'channel')
    OR (source = 'jira' AND kind IN ('jira_issue', 'jira_project', 'jira_epic'))
    OR (source IN ('hubspot', 'pipedrive', 'attio', 'salesforce', 'close')
        AND kind IN ('crm_pipeline', 'crm_company', 'crm_contact', 'crm_deal'))
) NOT VALID;

ALTER TABLE import_one_click_run DROP CONSTRAINT import_one_click_run_source_check;
ALTER TABLE import_one_click_run ADD CONSTRAINT import_one_click_run_source_check
    CHECK (source IN (
        'notion', 'linear', 'jira',
        'hubspot', 'pipedrive', 'attio', 'salesforce', 'close'
    )) NOT VALID;

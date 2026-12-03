-- no-transaction
-- One team copy per task-tool object, as for Notion, Linear and Jira: the
-- first teammate to claim (`importing`) or finish (`imported`) an object owns
-- it and later importers link to that copy. No existing row has a task-tool
-- source. A failed build leaves an INVALID index that IF NOT EXISTS would
-- skip; validate_task_tool_imports refuses to finish until it is valid.
CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS import_entity_task_tool_team_object_key
    ON import_entity (source, team_id, foreign_id)
    WHERE team_id IS NOT NULL
      AND source IN ('asana', 'trello', 'clickup', 'github', 'todoist', 'monday')
      AND status IN ('importing', 'imported');

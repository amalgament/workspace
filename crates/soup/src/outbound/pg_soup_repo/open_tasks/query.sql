-- Open tasks for one viewer: tasks whose Assignees property names them, not
-- completed, most recently updated first.
--
-- The scan starts from the viewer's own assignments through the Assignees
-- value index (idx_ep_assignee_value_gin, whose predicate is the literal
-- property id below), so its cost follows how many tasks name the viewer,
-- not how much they can see. Each candidate then passes the shared document
-- gate: it exists, is undeleted, and an entity_access row matches one of the
-- viewer's sources (the same rule as the soup listings).
--
-- MATERIALIZED: the gate runs once per candidate, and an inlined CTE would
-- rebuild the viewer's source list (a scan of channel participants) each
-- time. On the Harbor Bench seed (1,006 candidates) that was 101 of 111 ms;
-- materialized, the query takes 43 ms and returns the same rows.
WITH user_source_ids AS MATERIALIZED (
    SELECT cp.channel_id::text as source_id FROM comms_channel_participants cp
        WHERE cp.user_id = $1 AND cp.left_at IS NULL
    UNION ALL
    SELECT t.team_id::text FROM team_user t
        WHERE t.user_id = $1
    UNION ALL
    SELECT $1
)
SELECT d.id, COALESCE(d.name, '') AS name, d."updatedAt"::timestamptz AS updated_at
FROM entity_properties ep_assignees
JOIN "Document" d ON d.id = ep_assignees.entity_id
WHERE ep_assignees.property_definition_id = '{assignees}'
    AND ep_assignees.entity_type = 'TASK'
    AND ep_assignees.values->'value' @> jsonb_build_array(jsonb_build_object('entity_id', $1::text))
    AND EXISTS (
        SELECT 1 FROM document_sub_type dst
        WHERE dst.document_id = d.id AND dst.sub_type = 'task'
    )
    AND NOT EXISTS (
        SELECT 1 FROM entity_properties ep_status
        WHERE ep_status.entity_id = d.id
            AND ep_status.entity_type = 'TASK'
            AND ep_status.property_definition_id = '{status}'
            AND ep_status.values->'value' ? '{completed}'
    )
    AND {document_gate}
ORDER BY d."updatedAt" DESC, d.id
LIMIT $2

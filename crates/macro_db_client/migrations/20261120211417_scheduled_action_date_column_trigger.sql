-- Routines can run when rows of a table reach the date in one of their
-- columns. A date_column routine keeps its trigger in trigger_config, like
-- `once`, and stands alone: it never joins `multiple`.
ALTER TABLE scheduled_action DROP CONSTRAINT scheduled_action_trigger_shape_check;
ALTER TABLE scheduled_action
ADD CONSTRAINT scheduled_action_trigger_shape_check CHECK (
    (
        (trigger_type = 'cron'
            AND schedule IS NOT NULL
            AND timezone IS NOT NULL
            AND event_filters IS NULL
            AND event_activated_at IS NULL)
        OR
        (trigger_type = 'events'
            AND schedule IS NULL
            AND timezone IS NULL
            AND next_run_at IS NULL
            AND event_filters IS NOT NULL
            AND CASE WHEN jsonb_typeof(event_filters) = 'array'
                THEN jsonb_array_length(event_filters) BETWEEN 1 AND 32
                ELSE FALSE END
            AND event_activated_at IS NOT NULL)
        OR
        (trigger_type = 'once'
            AND schedule IS NULL
            AND timezone IS NULL
            AND event_filters IS NULL
            AND event_activated_at IS NULL
            AND trigger_config IS NOT NULL
            AND trigger_config->>'type' = 'once'
            AND trigger_config->>'at' IS NOT NULL)
        OR
        (trigger_type = 'date_column'
            AND schedule IS NULL
            AND timezone IS NULL
            AND event_filters IS NULL
            AND event_activated_at IS NULL
            AND trigger_config IS NOT NULL
            AND trigger_config->>'type' = 'date_column'
            AND trigger_config->>'database_id' IS NOT NULL
            AND trigger_config->>'table_id' IS NOT NULL
            AND trigger_config->>'column' IS NOT NULL)
        OR
        (trigger_type = 'multiple'
            AND schedule IS NULL
            AND timezone IS NULL
            AND trigger_config IS NOT NULL
            AND trigger_config->>'type' = 'multiple'
            AND (
                (event_filters IS NULL AND event_activated_at IS NULL)
                OR
                (event_filters IS NOT NULL AND event_activated_at IS NOT NULL
                    AND CASE WHEN jsonb_typeof(event_filters) = 'array'
                        THEN jsonb_array_length(event_filters) BETWEEN 1 AND 32
                        ELSE FALSE END)
            ))
    ) IS TRUE
);

-- A routine contains between one and sixteen schedule, once and event
-- triggers, or one date_column trigger alone.
ALTER TABLE scheduled_action DROP CONSTRAINT scheduled_action_supported_triggers_check;
ALTER TABLE scheduled_action
ADD CONSTRAINT scheduled_action_supported_triggers_check CHECK (
    (trigger_type IN ('cron', 'events', 'once', 'date_column') OR (
        trigger_type = 'multiple'
        AND CASE WHEN jsonb_typeof(trigger_config->'triggers') = 'array'
            THEN jsonb_array_length(trigger_config->'triggers') BETWEEN 1 AND 16
                AND jsonb_array_length(jsonb_path_query_array(
                    trigger_config,
                    '$.triggers[*] ? (@.type == "cron" || @.type == "events" || @.type == "once")'
                )) = jsonb_array_length(trigger_config->'triggers')
            ELSE FALSE END
    )) IS TRUE
);

-- How far a date_column routine has handed rows out: every row whose date
-- and id come at or before (due_through_at, due_through_row) was handed out,
-- or was due before the routine watched its table. due_through_revision is
-- the configuration it was set under; a changed trigger starts watching
-- again from its first check. A run advances these in the same statement
-- that checks its claim, so no window is handed out twice.
-- due_read_failed_at is when a failed read of the watched table was last
-- written to the routine's history, so a table that stays unreadable is
-- reported once and then at most hourly; a read that works clears it.
ALTER TABLE scheduled_action
    ADD COLUMN due_through_at TIMESTAMPTZ,
    ADD COLUMN due_through_row UUID,
    ADD COLUMN due_through_revision BIGINT,
    ADD COLUMN due_read_failed_at TIMESTAMPTZ;

ALTER TABLE scheduled_action
ADD CONSTRAINT scheduled_action_due_through_check CHECK (
    (due_through_at IS NULL) = (due_through_row IS NULL)
    AND (due_through_at IS NULL) = (due_through_revision IS NULL)
);

-- Wakes find the routines watching a table.
CREATE INDEX scheduled_action_date_column_table_idx
    ON scheduled_action ((trigger_config->>'table_id'))
    WHERE trigger_type = 'date_column';

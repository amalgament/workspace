-- A dashboard stores the questions its widgets ask, never the records they
-- read: each widget's query runs as the viewer every time it is shown.
CREATE TABLE dashboard_entities (
    id UUID PRIMARY KEY,
    -- The team the dashboard belongs to; NULL for a creator with no team,
    -- whose dashboard only its owner can render.
    team_id UUID REFERENCES team(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    user_id TEXT NOT NULL REFERENCES "User"(id) ON DELETE CASCADE ON UPDATE CASCADE,
    -- Readers refuse a version they do not know.
    widgets_version SMALLINT NOT NULL DEFAULT 1,
    widgets JSONB NOT NULL DEFAULT '[]'::jsonb CHECK (jsonb_typeof(widgets) = 'array'),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX dashboard_entities_team ON dashboard_entities(team_id);
CREATE INDEX dashboard_entities_user ON dashboard_entities(user_id);

-- entity_access has no foreign key to this table; drop the grants with it.
CREATE FUNCTION clean_up_dashboard() RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM entity_access WHERE entity_id = OLD.id AND entity_type = 'dashboard';
    RETURN NULL;
END $$;
CREATE TRIGGER dashboard_cleanup AFTER DELETE ON dashboard_entities
FOR EACH ROW EXECUTE FUNCTION clean_up_dashboard();

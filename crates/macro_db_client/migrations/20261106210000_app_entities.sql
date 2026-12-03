-- An app is a custom screen the AI writes for a person: HTML, CSS and JS that
-- runs sandboxed in the workspace and reads data only as its viewer. It stores
-- code and named queries, never the records they read.
CREATE TABLE app_entities (
    id UUID PRIMARY KEY,
    -- The team the app belongs to; NULL for a creator with no team, whose app
    -- only its owner can open.
    team_id UUID REFERENCES team(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    user_id TEXT NOT NULL REFERENCES "User"(id) ON DELETE CASCADE ON UPDATE CASCADE,
    -- The version the app shows; every edit and restore adds a new one.
    current_version INTEGER NOT NULL CHECK (current_version >= 1),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX app_entities_team ON app_entities(team_id);
CREATE INDEX app_entities_user ON app_entities(user_id);

-- Every saved state of an app's source. Rows are never changed, so any
-- version can be restored.
CREATE TABLE app_versions (
    app_id UUID NOT NULL REFERENCES app_entities(id) ON DELETE CASCADE,
    version INTEGER NOT NULL CHECK (version >= 1),
    -- Readers refuse a source version they do not know.
    source_version SMALLINT NOT NULL DEFAULT 1,
    html TEXT NOT NULL,
    css TEXT NOT NULL,
    js TEXT NOT NULL,
    -- Named workspace queries the app may run, as a JSON array.
    queries JSONB NOT NULL DEFAULT '[]'::jsonb CHECK (jsonb_typeof(queries) = 'array'),
    -- What changed, in a few words.
    note TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (app_id, version)
);

-- entity_access has no foreign key to this table; drop the grants with it.
CREATE FUNCTION clean_up_app() RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM entity_access WHERE entity_id = OLD.id AND entity_type = 'app';
    RETURN NULL;
END $$;
CREATE TRIGGER app_cleanup AFTER DELETE ON app_entities
FOR EACH ROW EXECUTE FUNCTION clean_up_app();

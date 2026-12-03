-- A worker is server code the AI writes for a person: a JavaScript module
-- that runs sandboxed, as the person who runs it, over the workspace data
-- its manifest declares. It stores code, never the records it reads.
CREATE TABLE worker_entities (
    id UUID PRIMARY KEY,
    -- The team the worker belongs to; NULL for a creator with no team, whose
    -- worker only its owner can open or run.
    team_id UUID REFERENCES team(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    user_id TEXT NOT NULL REFERENCES "User"(id) ON DELETE CASCADE ON UPDATE CASCADE,
    -- The version that runs; every edit and restore adds a new one.
    current_version INTEGER NOT NULL CHECK (current_version >= 1),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX worker_entities_team ON worker_entities(team_id);
CREATE INDEX worker_entities_user ON worker_entities(user_id);

-- Every saved state of a worker's code. Rows are never changed, so any
-- version can be restored.
CREATE TABLE worker_versions (
    worker_id UUID NOT NULL REFERENCES worker_entities(id) ON DELETE CASCADE,
    version INTEGER NOT NULL CHECK (version >= 1),
    -- Readers refuse a source version they do not know.
    source_version SMALLINT NOT NULL DEFAULT 1,
    -- The ES module exporting `main`.
    source TEXT NOT NULL,
    -- What the code may reach, checked on save against what the saver can
    -- open; a runner must have allowed exactly these rights.
    manifest JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(manifest) = 'object'),
    -- What changed, in a few words.
    note TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (worker_id, version)
);

-- A person allowing a worker's manifest. A worker runs as someone who did
-- not write its current version only while the rights they allowed equal
-- that version's.
CREATE TABLE worker_consents (
    worker_id UUID NOT NULL REFERENCES worker_entities(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES "User"(id) ON DELETE CASCADE ON UPDATE CASCADE,
    -- The manifest's rights, without display names.
    manifest JSONB NOT NULL CHECK (jsonb_typeof(manifest) = 'object'),
    -- The one version this person approved to run unattended (from a
    -- schedule or an event) as them. Writing a version, even through the AI,
    -- never approves it; any later version needs a new approval.
    approved_version INTEGER,
    granted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (worker_id, user_id)
);
CREATE INDEX worker_consents_user ON worker_consents(user_id);

-- Every run, including refused and skipped ones. Input, result, error and
-- logs are truncated before they are stored, and deleted after the
-- retention period; the row's outline stays for limits and audit.
CREATE TABLE worker_runs (
    id UUID PRIMARY KEY,
    worker_id UUID NOT NULL REFERENCES worker_entities(id) ON DELETE CASCADE,
    version INTEGER NOT NULL,
    -- The worker's team when the run was admitted, for team limits.
    team_id UUID,
    -- The person whose rights the run used.
    run_as TEXT NOT NULL,
    -- Who or what started it.
    trigger TEXT NOT NULL CHECK (trigger IN ('manual', 'schedule', 'event', 'app', 'mcp')),
    routine_id UUID,
    -- The routine firing (its schedule slot or event) this run answers, set
    -- only on a run that was admitted, so a firing a restarted server hands
    -- out again never runs twice while a refused firing may be tried again.
    routine_firing TEXT,
    -- How many worker runs led to this one through its own writes; refused
    -- past 1 so a worker can never trigger itself in a loop.
    depth SMALLINT NOT NULL DEFAULT 0 CHECK (depth >= 0),
    -- 'interactive' (30 s) or 'long' (5 min).
    profile TEXT NOT NULL CHECK (profile IN ('interactive', 'long')),
    status TEXT NOT NULL CHECK (status IN (
        'running', 'succeeded', 'failed', 'timed_out', 'cancelled', 'refused', 'skipped', 'busy'
    )),
    -- The meter's charge, stored before the code starts so a crash never
    -- leaves it open; NULL when the meter charged nothing.
    charge_id UUID,
    -- Set once the meter was told how the run ended.
    metered_at TIMESTAMPTZ,
    -- Whether the sandbox process started.
    started BOOLEAN NOT NULL DEFAULT false,
    -- Workspace calls the run made, held to the profile's limit.
    api_calls INTEGER NOT NULL DEFAULT 0 CHECK (api_calls >= 0),
    input JSONB,
    result JSONB,
    error TEXT,
    logs TEXT,
    truncated BOOLEAN NOT NULL DEFAULT false,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at TIMESTAMPTZ,
    duration_ms INTEGER CHECK (duration_ms >= 0)
);
CREATE INDEX worker_runs_worker ON worker_runs(worker_id, created_at DESC);
CREATE INDEX worker_runs_team ON worker_runs(team_id, created_at DESC);
CREATE UNIQUE INDEX worker_runs_routine_firing ON worker_runs(routine_id, routine_firing)
    WHERE routine_firing IS NOT NULL;
CREATE INDEX worker_runs_open ON worker_runs(created_at) WHERE status = 'running' OR metered_at IS NULL;

-- A team's switch that stops every worker at once: no run is admitted and
-- every running one loses its workspace access.
CREATE TABLE worker_team_controls (
    team_id UUID PRIMARY KEY REFERENCES team(id) ON DELETE CASCADE,
    paused BOOLEAN NOT NULL,
    changed_by TEXT NOT NULL,
    changed_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- entity_access has no foreign key to this table; drop the grants with it.
CREATE FUNCTION clean_up_worker() RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM entity_access WHERE entity_id = OLD.id AND entity_type = 'worker';
    RETURN NULL;
END $$;
CREATE TRIGGER worker_cleanup AFTER DELETE ON worker_entities
FOR EACH ROW EXECUTE FUNCTION clean_up_worker();

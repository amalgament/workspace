-- Add migration script here
SET lock_timeout = '5s';

CREATE TABLE code_projects (
    id UUID PRIMARY KEY,
    team_id UUID NOT NULL REFERENCES team(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('worker', 'internal_app', 'external_app', 'site')),
    name TEXT NOT NULL,
    artifacts_namespace TEXT NOT NULL,
    artifacts_repo TEXT NOT NULL,
    default_branch TEXT NOT NULL DEFAULT 'main',
    head_sha TEXT,
    size_bytes BIGINT NOT NULL DEFAULT 0 CHECK (size_bytes BETWEEN 0 AND 104857600),
    created_by TEXT NOT NULL REFERENCES "User"(id) ON DELETE CASCADE ON UPDATE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    deleted_at TIMESTAMPTZ,
    purge_after TIMESTAMPTZ,
    UNIQUE (artifacts_namespace, artifacts_repo)
);
CREATE INDEX code_projects_team ON code_projects(team_id, created_at DESC) WHERE deleted_at IS NULL;

CREATE TABLE code_commits (
    project_id UUID NOT NULL REFERENCES code_projects(id) ON DELETE CASCADE,
    sha TEXT NOT NULL,
    parent_sha TEXT,
    branch TEXT NOT NULL,
    message TEXT NOT NULL,
    author_user_id TEXT NOT NULL REFERENCES "User"(id) ON DELETE CASCADE ON UPDATE CASCADE,
    via TEXT NOT NULL CHECK (via IN ('chat', 'mcp', 'staff_git', 'restore', 'template')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (project_id, sha)
);
CREATE INDEX code_commits_history ON code_commits(project_id, created_at DESC);

CREATE TABLE code_drafts (
    project_id UUID NOT NULL REFERENCES code_projects(id) ON DELETE CASCADE,
    branch TEXT NOT NULL,
    base_sha TEXT NOT NULL,
    created_by TEXT NOT NULL REFERENCES "User"(id) ON DELETE CASCADE ON UPDATE CASCADE,
    state TEXT NOT NULL CHECK (state IN ('open', 'merged', 'dropped')),
    PRIMARY KEY (project_id, branch)
);

CREATE TABLE code_team_controls (
    team_id UUID PRIMARY KEY REFERENCES team(id) ON DELETE CASCADE,
    publishing_paused BOOLEAN NOT NULL,
    changed_by TEXT NOT NULL REFERENCES "User"(id) ON DELETE CASCADE ON UPDATE CASCADE,
    changed_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

ALTER TABLE worker_entities ADD COLUMN project_id UUID REFERENCES code_projects(id) ON DELETE SET NULL;
ALTER TABLE worker_versions ADD COLUMN commit_sha TEXT;
ALTER TABLE worker_versions ADD COLUMN bundle_sha256 TEXT;
ALTER TABLE app_entities ADD COLUMN project_id UUID REFERENCES code_projects(id) ON DELETE SET NULL;
ALTER TABLE app_versions ADD COLUMN commit_sha TEXT;

CREATE FUNCTION clean_up_code_project() RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM entity_access WHERE entity_id = OLD.id AND entity_type = 'code_project';
    RETURN NULL;
END $$;
CREATE TRIGGER code_project_cleanup AFTER DELETE ON code_projects
FOR EACH ROW EXECUTE FUNCTION clean_up_code_project();

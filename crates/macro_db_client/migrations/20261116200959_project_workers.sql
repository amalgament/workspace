SET lock_timeout = '5s';

-- A code project of kind worker runs as one worker. When the newest version
-- on its main line cannot be built into something that runs (a bad
-- manifest, an import that is not allowed, too large), the reason is kept
-- here for the tools and the project page; the worker keeps running the
-- version before it. NULL when the newest version is the one that runs.
ALTER TABLE code_projects ADD COLUMN run_blocked_reason TEXT;

-- One worker per project: two saves racing to create it cannot both win.
CREATE UNIQUE INDEX worker_entities_project ON worker_entities(project_id)
    WHERE project_id IS NOT NULL;

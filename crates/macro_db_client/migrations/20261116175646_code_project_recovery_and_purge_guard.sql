SET lock_timeout = '5s';

-- A commit that reached the repository while its audit row was lost is
-- adopted later as 'recovered'. Its author is unknown, so only those rows
-- may leave the author empty.
ALTER TABLE code_commits DROP CONSTRAINT code_commits_via_check;
ALTER TABLE code_commits ADD CONSTRAINT code_commits_via_check
    CHECK (via IN ('chat', 'mcp', 'staff_git', 'restore', 'template', 'recovered'));
ALTER TABLE code_commits ALTER COLUMN author_user_id DROP NOT NULL;
ALTER TABLE code_commits ADD CONSTRAINT code_commits_author_known
    CHECK (author_user_id IS NOT NULL OR via = 'recovered');

-- Only a deleted project can be scheduled for purge.
ALTER TABLE code_projects ADD CONSTRAINT code_projects_purge_requires_delete
    CHECK (purge_after IS NULL OR deleted_at IS NOT NULL);

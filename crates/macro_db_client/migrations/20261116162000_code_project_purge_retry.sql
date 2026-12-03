SET lock_timeout = '5s';

ALTER TABLE code_projects ADD COLUMN purge_attempted_at TIMESTAMPTZ;

-- Import projections (a folder's first round, attachment rechecks) are bulk
-- work; live ones (new mail, user actions) are claimed ahead of them.
-- A constant default adds the column without rewriting the table.
ALTER TABLE email_projection_outbox ADD COLUMN is_import boolean NOT NULL DEFAULT false;

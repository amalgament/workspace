-- Apps get a trash, like documents, databases, forms and pipelines: a trashed
-- app is left out of every list and refuses to open until its owner restores
-- it. NULL means not trashed. Adding a nullable column with no default
-- rewrites nothing and takes only a brief lock.
-- An ACCESS EXCLUSIVE lock even for a metadata-only add: give up rather
-- than queue every app read behind a long transaction.
SET LOCAL lock_timeout = '5s';
ALTER TABLE app_entities ADD COLUMN trashed_at TIMESTAMPTZ;

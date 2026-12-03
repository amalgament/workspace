-- Identifies one staged plan of a workspace import run: set anew each time a
-- run starts, so an approval names the plan the person saw and a re-staged
-- plan cannot be approved by an approval of the old one. Nullable: runs
-- started before this column have no plan id and cannot be approved by id.
ALTER TABLE import_run ADD COLUMN plan_id UUID;

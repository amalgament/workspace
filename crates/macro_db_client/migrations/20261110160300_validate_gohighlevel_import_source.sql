-- Validate the widened checks outside the migration that installed them, so
-- the scans do not hold that migration's exclusive table locks.
SET LOCAL lock_timeout = '5s';

ALTER TABLE import_entity VALIDATE CONSTRAINT import_entity_source_check;
ALTER TABLE import_entity VALIDATE CONSTRAINT import_entity_kind_check;
ALTER TABLE import_run VALIDATE CONSTRAINT import_run_source_check;
ALTER TABLE import_one_click_run VALIDATE CONSTRAINT import_one_click_run_source_check;

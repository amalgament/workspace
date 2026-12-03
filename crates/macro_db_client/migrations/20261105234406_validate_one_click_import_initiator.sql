-- Validate the widened initiator check outside the migration that installed
-- it, so the scan does not hold that migration's exclusive table lock.
SET LOCAL lock_timeout = '5s';

ALTER TABLE import_entity VALIDATE CONSTRAINT import_entity_initiator_check;

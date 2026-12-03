-- An event run that went back to waiting because nothing could start yet
-- (a worker's team was busy) waits until `not_before`, backing off: 30
-- seconds, doubling with each deferral, at most 5 minutes. Older rows and
-- new admissions have no backoff.
ALTER TABLE scheduled_action_event_run
    ADD COLUMN not_before TIMESTAMPTZ,
    ADD COLUMN deferrals SMALLINT NOT NULL DEFAULT 0 CHECK (deferrals >= 0);

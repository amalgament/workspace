-- One-click workspace imports: copy everything a connected Notion, Linear or
-- Jira workspace holds, with no decision model and no review.
--
-- `import_run.one_click` marks a run started that way, so a process adopting
-- it resumes the right job: planning goes straight on to writing, and the
-- write covers the rows the one-click plan staged (initiator 'one_click', no
-- review). `import_one_click_run` keeps one row per one-click attempt with
-- its final report, so the person can see past imports; `import_run` holds
-- only the latest run per source.
--
-- Additive: the check widens (validated by the next migration), the new
-- column is defaulted, and code deployed before this change never reads the
-- new table. Run history has no foreign key, like `import_run`: it is keyed by
-- the user id text and points at nothing that could be deleted under it.
SET LOCAL lock_timeout = '5s';

ALTER TABLE import_entity DROP CONSTRAINT import_entity_initiator_check;
ALTER TABLE import_entity ADD CONSTRAINT import_entity_initiator_check
    CHECK (initiator IN ('onboarding', 'chat', 'archive', 'manual', 'one_click'))
    NOT VALID;

ALTER TABLE import_run
    ADD COLUMN one_click BOOLEAN NOT NULL DEFAULT FALSE;

CREATE TABLE import_one_click_run (
    id          UUID PRIMARY KEY,
    user_id     TEXT NOT NULL,
    source      TEXT NOT NULL CHECK (source IN ('notion', 'linear', 'jira')),
    status      import_run_status NOT NULL,
    error       TEXT,
    -- The workspace import report as the run ended; NULL while it runs.
    report      JSONB,
    started_at  TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    finished_at TIMESTAMPTZ
);

CREATE INDEX import_one_click_run_user_idx
    ON import_one_click_run (user_id, started_at DESC);

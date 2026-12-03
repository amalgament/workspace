-- Research data (treg) paid from prepaid credits at cost, on the platform's
-- holds (crates/ai_billing/src/outbound/pg_research_funding.rs). A run is
-- one or more platform messages; a batch of data calls is one attempt of its
-- message. These rows are money records: they are kept, never cascaded away
-- with a team or user, like ai_platform_attempt_funding.

CREATE TABLE research_run (
    run_id UUID PRIMARY KEY,
    team_id UUID NOT NULL,
    user_id TEXT NOT NULL,
    opened_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    closed_at TIMESTAMPTZ,
    settled_at TIMESTAMPTZ,
    charged_minor BIGINT CHECK (charged_minor >= 0),
    CHECK (settled_at IS NULL OR closed_at IS NOT NULL)
);

-- A team's research spend today, for its daily limit.
CREATE INDEX research_run_team_opened ON research_run (team_id, opened_at);
-- Runs left unsettled, for recovery.
CREATE INDEX research_run_unsettled ON research_run (opened_at) WHERE settled_at IS NULL;

CREATE TABLE research_message (
    message_id UUID PRIMARY KEY,
    run_id UUID NOT NULL REFERENCES research_run (run_id) ON DELETE RESTRICT,
    ordinal INT NOT NULL CHECK (ordinal >= 0),
    settled_at TIMESTAMPTZ,
    charged_minor BIGINT CHECK (charged_minor >= 0),
    UNIQUE (run_id, ordinal)
);

CREATE TABLE research_batch (
    batch_id UUID PRIMARY KEY,
    message_id UUID NOT NULL REFERENCES research_message (message_id) ON DELETE RESTRICT,
    run_id UUID NOT NULL REFERENCES research_run (run_id) ON DELETE RESTRICT,
    calls INT NOT NULL CHECK (calls > 0),
    organization_id UUID NOT NULL,
    reservation_id UUID NOT NULL,
    -- The original hold; 0 for listed staff, whose cost is held against their own cap.
    amount_minor BIGINT NOT NULL CHECK (amount_minor >= 0),
    -- What the platform holds after the trim, when lowered.
    trimmed_minor BIGINT CHECK (trimmed_minor > 0),
    max_cost_micros BIGINT NOT NULL CHECK (max_cost_micros > 0),
    -- What the batch charges, once finished: treg's report, at least $0.001 a call.
    cost_micros BIGINT CHECK (cost_micros >= 0),
    state TEXT NOT NULL DEFAULT 'held' CHECK (state IN ('held', 'armed', 'finished', 'unknown', 'unsent')),
    staff_platform_user_id UUID,
    staff_day DATE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK ((staff_platform_user_id IS NULL) = (staff_day IS NULL)),
    CHECK (state <> 'finished' OR cost_micros IS NOT NULL)
);

CREATE INDEX research_batch_run ON research_batch (run_id);
CREATE INDEX research_batch_message ON research_batch (message_id);

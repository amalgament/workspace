-- A funded run that is still working renews its lease, so the orphan scan
-- does not fence a long run (a tool approval, a long import) whose newest
-- hold is over an hour old. One row per run, renewed in place; a run that
-- stops renewing becomes eligible for the scan after the lease lapses.
-- Additive: older binaries neither read nor write it.
CREATE TABLE ai_platform_run_lease (
    run_id UUID PRIMARY KEY,
    renewed_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

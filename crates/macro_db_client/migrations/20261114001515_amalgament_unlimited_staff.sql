-- Unlimited staff (owner decision 2026-11-13).
-- The platform says who is listed staff; their own AI is never billed to the
-- organization they work in. Their usage keeps its real cost (so totals still
-- match the provider's bill) and is marked here, which keeps it out of every
-- charge batch. Adding a column with a constant default rewrites nothing.
ALTER TABLE ai_usage
    ADD COLUMN amalgament_unbilled BOOLEAN NOT NULL DEFAULT FALSE;

-- Listed staff's own cost per UTC day that is not in ai_usage (outside
-- actions, at our cost), and whether the operator was told it passed the
-- day's alert. AI cost is summed from ai_usage. The daily cap stops new
-- staff work and is never billed to a client.
CREATE TABLE amalgament_staff_cost_day (
    platform_user_id UUID NOT NULL,
    day DATE NOT NULL,
    outside_micros BIGINT NOT NULL DEFAULT 0 CHECK (outside_micros >= 0),
    alerted BOOLEAN NOT NULL DEFAULT FALSE,
    PRIMARY KEY (platform_user_id, day)
);

-- Outside actions to apps in Composio's most expensive tier (Salesforce,
-- QuickBooks, Google Ads and the rest of that list) are priced on their own
-- (owner decision 2026-11-10: 3 credits each, no free allowance). They
-- are counted apart from other outside calls so the platform can price them;
-- both still count toward the daily and per-run caps. A constant default
-- takes no rewrite.
SET LOCAL lock_timeout = '5s';

ALTER TABLE amalgament_agent_action
    ADD COLUMN outside_premium_calls BIGINT NOT NULL DEFAULT 0
        CHECK (outside_premium_calls >= 0);

ALTER TABLE amalgament_ai_charge_batch
    ADD COLUMN outside_premium_calls BIGINT NOT NULL DEFAULT 0
        CHECK (outside_premium_calls >= 0);

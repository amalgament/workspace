-- How often a Composio link syncs depends on whether its owner's organization
-- has bought credits: once a day (interval_seconds = 86400) until it has,
-- hourly (NULL) after. Each sync is a paid proxy call.
--
-- * cadence_checked_at is when the platform was last asked for the link's
--   owner; NULL means never, so a new link is decided on the next pass.
-- * purchase_seen_at is when the platform said the organization had bought
--   credits. A purchase never reverts, so such a link is not asked again.
-- * manual_refreshes counts "Refresh now" uses on manual_refresh_day (UTC),
--   so a daily link gets only a few manual syncs a day.
--
-- The new columns are nullable or have a constant default: adding them
-- rewrites nothing.
SET LOCAL lock_timeout = '5s';

ALTER TABLE email_link_sync_policy
    ADD COLUMN cadence_checked_at TIMESTAMPTZ,
    ADD COLUMN purchase_seen_at   TIMESTAMPTZ,
    ADD COLUMN manual_refresh_day DATE,
    ADD COLUMN manual_refreshes   SMALLINT NOT NULL DEFAULT 0
        CHECK (manual_refreshes >= 0);

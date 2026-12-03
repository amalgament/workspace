-- Runs in the install window with every service stopped.
SET LOCAL lock_timeout = '5s';

-- Whether a publication is its business's site: served at the root of each
-- of the business's live hostnames (https://example.com/, /contact), not
-- only under /a/<slug>. At most one per business.
ALTER TABLE app_publications ADD COLUMN home boolean NOT NULL DEFAULT false;

CREATE UNIQUE INDEX app_publications_one_home_per_team
    ON app_publications (team_id) WHERE home;

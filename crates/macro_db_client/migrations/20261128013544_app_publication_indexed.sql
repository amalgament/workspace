-- Runs in the install window with every service stopped.
SET LOCAL lock_timeout = '5s';

-- Whether search engines may index a publication's pages. Off for every
-- publication made before the choice existed, as they were served noindex.
ALTER TABLE app_publications ADD COLUMN indexed boolean NOT NULL DEFAULT false;

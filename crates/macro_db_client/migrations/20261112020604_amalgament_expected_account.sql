-- Accounts the Amalgament identity bridge is about to create. In production
-- the create-user webhook admits a new FusionAuth user only when the bridge
-- announced it here first (same id, same address, within 15 minutes), so no
-- other path (passwordless, password, a social provider) can open an account.
-- The webhook deletes the row when it admits the user; rows left by a launch
-- that failed before FusionAuth answered are deleted once stale.
CREATE TABLE amalgament_expected_account (
    fusionauth_user_id UUID        PRIMARY KEY,
    email              TEXT        NOT NULL,
    expected_at        TIMESTAMPTZ NOT NULL
);

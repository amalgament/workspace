-- The provider account a connected app's grant is scoped to, for apps whose
-- API needs it named on every request and whose token does not reveal it
-- (a HighLevel location id). Not a credential: the token itself stays with
-- the connections provider. Tied to the grant it was recorded with, and
-- removed with the connection.
CREATE TABLE connected_app_provider_accounts (
    user_id TEXT NOT NULL,
    app_slug TEXT NOT NULL,
    account_id TEXT NOT NULL,
    provider_account TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (user_id, app_slug),
    FOREIGN KEY (user_id, app_slug)
        REFERENCES pipedream_mcp_connections (user_id, app_slug)
        ON DELETE CASCADE
);

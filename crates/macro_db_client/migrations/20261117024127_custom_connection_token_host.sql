-- A custom connection still calls exactly one API host, but its OAuth
-- sign-in may go to a separate token host (for example, sign-in at
-- sso.example.com and data at api.example.com, as ADFS, Okta, Azure AD,
-- Auth0 and Salesforce deployments often work). The token host is stored,
-- shown to the person and confirmed with the access list, and used only for
-- the token request.
--
-- This replaces custom_connections_one_host. Every row that check allowed
-- stays valid: it has no token host, and the service kept its token URL on
-- its one host (compared lowercase, without a trailing dot, as the service
-- compared it).
SET LOCAL lock_timeout = '5s';

ALTER TABLE custom_connections ADD COLUMN token_host TEXT;

ALTER TABLE custom_connections DROP CONSTRAINT custom_connections_one_host;

-- One API host. A token URL is on the API host or on the stored token host;
-- a token host is exactly its token URL's host, and never the API host.
ALTER TABLE custom_connections
    ADD CONSTRAINT custom_connections_one_api_host CHECK (
        cardinality(hosts) = 1
        AND (
            token_url IS NULL
            OR coalesce(
                rtrim(lower(substring(token_url FROM '^https://([^/?#:@]+)')), '.')
                    IN (hosts[1], token_host),
                false
            )
        )
        AND (
            token_host IS NULL
            OR coalesce(
                rtrim(lower(substring(token_url FROM '^https://([^/?#:@]+)')), '.') = token_host
                    AND token_host <> hosts[1],
                false
            )
        )
    );

-- Whatever writes the row, a new token host un-confirms the connection
-- until an owner or admin confirms it again, and clears its sealed login:
-- a password or client secret typed for one sign-in host is never sent to
-- another. The secret version moves on so no cached token outlives it (once,
-- when the statement did not already move it).
CREATE FUNCTION custom_connections_token_host_unconfirms() RETURNS trigger
    LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.token_host IS DISTINCT FROM OLD.token_host THEN
        NEW.access_confirmed := FALSE;
        NEW.secrets := NULL;
        IF NEW.secret_version = OLD.secret_version THEN
            NEW.secret_version := OLD.secret_version + 1;
        END IF;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER custom_connections_token_host_unconfirms
    BEFORE UPDATE ON custom_connections
    FOR EACH ROW EXECUTE FUNCTION custom_connections_token_host_unconfirms();

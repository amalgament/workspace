-- A connection can also hold the signing secret an app signs what it sends
-- with, so a worker can check a delivery's signature without seeing it.
ALTER TABLE custom_connections DROP CONSTRAINT custom_connections_auth_kind_check;
ALTER TABLE custom_connections ADD CONSTRAINT custom_connections_auth_kind_check CHECK (
    auth_kind IN (
        'bearer', 'header', 'basic', 'oauth_password', 'oauth_client_credentials',
        'signing_secret'
    )
);

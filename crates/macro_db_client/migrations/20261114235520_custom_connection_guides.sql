-- What the person sees when they enter a connection's login: for each
-- field, a label in the app's own words, where to find it, and an optional
-- help page on one of the connection's hosts. Plain text, written by the AI
-- when it makes the connection; never a secret.
ALTER TABLE custom_connections
    ADD COLUMN field_guides JSONB NOT NULL DEFAULT '[]'::jsonb
        CHECK (jsonb_typeof(field_guides) = 'array'),
    -- A harmless path a "Test the connection" GET reads, on the first host.
    ADD COLUMN test_path TEXT;

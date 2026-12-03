-- What a custom connection may do, by construction: the read path templates
-- (GET and HEAD only) and the declared write operations, each a method, a
-- path template, a plain description and whether it reaches people. Both
-- are proposed when the connection is made and run only once an owner or
-- admin confirms them. The old on/off write switch is replaced; no
-- connection has been used outside development yet.
ALTER TABLE custom_connections
    ADD COLUMN read_paths JSONB NOT NULL DEFAULT '[]'::jsonb
        CHECK (jsonb_typeof(read_paths) = 'array'),
    ADD COLUMN operations JSONB NOT NULL DEFAULT '[]'::jsonb
        CHECK (jsonb_typeof(operations) = 'array'),
    ADD COLUMN access_confirmed BOOLEAN NOT NULL DEFAULT FALSE,
    DROP COLUMN writes_allowed;

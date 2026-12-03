-- What each app version may reach through the bridge: the databases and
-- tables it reads and writes, and whether it reads contacts, companies,
-- tasks, documents or projects, or creates tasks. A version saved before
-- this has an empty manifest, so it may only show notices until edited.
ALTER TABLE app_versions
    ADD COLUMN manifest JSONB NOT NULL DEFAULT '{}'::jsonb
        CHECK (jsonb_typeof(manifest) = 'object');

-- A viewer allowing an app's manifest. An app runs for someone who did not
-- write its current version only while the rights they allowed equal that
-- version's; a new manifest needs a new consent.
CREATE TABLE app_consents (
    app_id UUID NOT NULL REFERENCES app_entities(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES "User"(id) ON DELETE CASCADE ON UPDATE CASCADE,
    -- The manifest's rights, without display names.
    manifest JSONB NOT NULL CHECK (jsonb_typeof(manifest) = 'object'),
    granted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (app_id, user_id)
);
CREATE INDEX app_consents_user ON app_consents(user_id);

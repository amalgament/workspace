-- Pages of a CRM read kept as they arrive, so a read that stops part way
-- resumes from its last page instead of starting over.
--
-- `import_crm_read` names the one read that may add pages for a user, app
-- and account: starting a read replaces it, so an older read still running
-- can no longer add pages and two reads never mix.
--
-- Pages hold provider records (names, emails, phones, notes). A finished
-- read deletes them, disconnecting the app deletes them, a sweep deletes any
-- over a day old (`created_at` index), and they go with their user.
CREATE TABLE import_crm_read (
    read_id UUID PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES "User"(id) ON UPDATE CASCADE ON DELETE CASCADE,
    app_slug TEXT NOT NULL,
    account TEXT NOT NULL,
    started_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (user_id, app_slug, account)
);

CREATE INDEX import_crm_read_started_at_idx ON import_crm_read (started_at);

CREATE TABLE import_crm_read_page (
    seq BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES "User"(id) ON UPDATE CASCADE ON DELETE CASCADE,
    app_slug TEXT NOT NULL,
    account TEXT NOT NULL,
    listing TEXT NOT NULL,
    next TEXT,
    items JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX import_crm_read_page_read_idx
    ON import_crm_read_page (user_id, app_slug, account, seq);

CREATE INDEX import_crm_read_page_created_at_idx ON import_crm_read_page (created_at);

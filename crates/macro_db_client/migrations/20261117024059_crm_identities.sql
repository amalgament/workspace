-- How outside systems name a team's CRM contacts (crates/crm, domain/feed),
-- so a data feed finds the same person again instead of adding a second one.
-- Additive: no existing table changes.
SET LOCAL lock_timeout = '5s';

-- One way a contact is known: a normalized email (lowercased), a phone in
-- E.164, or an outside system's own id for the person. An email or outside id
-- names one contact per team. A phone may be shared by several people, so it
-- is unique only per contact, and a phone that several contacts hold never
-- decides a match on its own.
CREATE TABLE crm_identities (
    id           UUID        PRIMARY KEY,
    team_id      UUID        NOT NULL REFERENCES team (id) ON DELETE CASCADE,
    contact_id   UUID        NOT NULL REFERENCES crm_contacts (id) ON DELETE CASCADE,
    kind         TEXT        NOT NULL CHECK (kind IN ('email', 'phone', 'external')),
    -- The outside system's slug for kind 'external'; empty otherwise.
    source       TEXT        NOT NULL DEFAULT '' CHECK (source ~ '^([a-z0-9][a-z0-9_-]{0,63})?$'),
    value        TEXT        NOT NULL CHECK (char_length(value) BETWEEN 1 AND 320),
    -- The person whose run or choice attached it.
    confirmed_by TEXT        NOT NULL,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK ((kind = 'external') = (source <> ''))
);

CREATE UNIQUE INDEX crm_identities_one_contact
    ON crm_identities (team_id, kind, source, value)
    WHERE kind <> 'phone';
CREATE UNIQUE INDEX crm_identities_phone
    ON crm_identities (team_id, kind, source, value, contact_id)
    WHERE kind = 'phone';
CREATE INDEX crm_identities_contact ON crm_identities (contact_id);
-- Lookups name the kind as a value, which the partial indexes above cannot
-- serve, so matching reads this one.
CREATE INDEX crm_identities_lookup ON crm_identities (team_id, kind, source, value);

-- What a feed could not decide and left for a person: a contact whose
-- identifiers point at several contacts (or at none, when it may not add
-- one), or a pipeline entry whose key matches several entries or none.
-- Nothing is merged or overwritten while an item is open. A repeat of the
-- same question finds the open item instead of adding another.
CREATE TABLE crm_review_items (
    id          UUID        PRIMARY KEY,
    team_id     UUID        NOT NULL REFERENCES team (id) ON DELETE CASCADE,
    kind        TEXT        NOT NULL CHECK (kind IN ('contact', 'pipeline_entry')),
    reason      TEXT        NOT NULL CHECK (char_length(reason) BETWEEN 1 AND 64),
    -- The pipeline, for a pipeline entry.
    pipeline_id UUID,
    -- What came in, normalized: identifiers and name, or key and fields.
    incoming    JSONB       NOT NULL,
    -- The contacts or entries it might be.
    candidates  UUID[]      NOT NULL DEFAULT '{}',
    dedupe_key  TEXT        NOT NULL CHECK (char_length(dedupe_key) BETWEEN 1 AND 128),
    -- The person the run acted for, the app that ran (its name then, for a
    -- person reading the item) and the run.
    created_by  TEXT        NOT NULL,
    source_name TEXT,
    worker_id   UUID,
    run_id      UUID,
    status      TEXT        NOT NULL DEFAULT 'open'
                            CHECK (status IN ('open', 'resolved', 'dismissed')),
    -- The contact a person chose or added, when resolved.
    resolved_contact_id UUID,
    resolved_by TEXT,
    resolved_at TIMESTAMPTZ,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX crm_review_items_open
    ON crm_review_items (team_id, dedupe_key)
    WHERE status = 'open';
CREATE INDEX crm_review_items_team ON crm_review_items (team_id, status, created_at);

-- A pipeline entry upsert a feed marked with an idempotency key, and what it
-- was told: the same key again within seven days gets that answer and
-- writes nothing, so a resent submission adds no second entry and appends
-- no note twice.
CREATE TABLE crm_feed_requests (
    team_id         UUID        NOT NULL REFERENCES team (id) ON DELETE CASCADE,
    pipeline_id     UUID        NOT NULL,
    idempotency_key TEXT        NOT NULL CHECK (char_length(idempotency_key) BETWEEN 1 AND 200),
    response        JSONB       NOT NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (team_id, pipeline_id, idempotency_key)
);
CREATE INDEX crm_feed_requests_created ON crm_feed_requests (created_at);

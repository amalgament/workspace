-- Do-not-contact for a team's CRM contacts, per channel (crates/crm). Sends
-- and calls check it through one gate (crm's ContactGate): an address held
-- here as blocked or unknown on the channel is not contacted. Kept by
-- address (an email for the email channel, an E.164 phone for SMS, call and
-- WhatsApp), so every address a contact has is checked, not only the first.
-- Written by imports (which may only make a state stricter or known) and by
-- a person's explicit choice (audited below).
CREATE TABLE crm_contact_dnd (
    team_id       UUID        NOT NULL REFERENCES team (id) ON DELETE CASCADE,
    address_kind  TEXT        NOT NULL CHECK (address_kind IN ('email', 'phone')),
    -- Lowercased and trimmed for email; E.164 for phone.
    address       TEXT        NOT NULL CHECK (char_length(address) BETWEEN 3 AND 320),
    channel       TEXT        NOT NULL CHECK (channel IN ('email', 'sms', 'call', 'whatsapp')),
    state         TEXT        NOT NULL CHECK (state IN ('blocked', 'allowed', 'unknown')),
    -- Where the state came from: an import's source ('gohighlevel'), or
    -- 'person' for a person's own choice, which an import never overrides
    -- toward allowed.
    source        TEXT        NOT NULL CHECK (char_length(source) BETWEEN 1 AND 64),
    -- The CRM contact the address belongs to, when known. Plain: the state
    -- outlives a deleted contact row, and the audit below must too.
    contact_id    UUID,
    updated_at    TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (team_id, address_kind, address, channel),
    CHECK ((address_kind = 'email') = (channel = 'email'))
);

CREATE INDEX crm_contact_dnd_contact_idx ON crm_contact_dnd (contact_id)
    WHERE contact_id IS NOT NULL;

-- Every change to crm_contact_dnd: who, when, from and to. Append-only (a
-- trigger refuses updates and deletes). No foreign keys, so deleting a team,
-- contact or person never needs to touch it.
CREATE TABLE crm_contact_dnd_audit (
    id           UUID        PRIMARY KEY,
    team_id      UUID        NOT NULL,
    address_kind TEXT        NOT NULL,
    address      TEXT        NOT NULL,
    channel      TEXT        NOT NULL,
    from_state   TEXT        CHECK (from_state IN ('blocked', 'allowed', 'unknown')),
    to_state     TEXT        NOT NULL CHECK (to_state IN ('blocked', 'allowed', 'unknown')),
    -- The person who chose it, or the import that read it ('import:gohighlevel').
    changed_by   TEXT        NOT NULL,
    contact_id   UUID,
    changed_at   TIMESTAMPTZ NOT NULL
);

CREATE INDEX crm_contact_dnd_audit_address_idx
    ON crm_contact_dnd_audit (team_id, address_kind, address, changed_at);

CREATE FUNCTION crm_contact_dnd_audit_immutable() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'the do-not-contact audit is append-only';
END;
$$;
CREATE TRIGGER crm_contact_dnd_audit_immutable
    BEFORE UPDATE OR DELETE ON crm_contact_dnd_audit
    FOR EACH ROW EXECUTE FUNCTION crm_contact_dnd_audit_immutable();

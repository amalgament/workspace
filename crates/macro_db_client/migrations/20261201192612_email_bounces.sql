-- Bounces read from delivery failure reports synced into the mailbox that
-- sent the message (crates/email, domain/bounce.rs). Each row is one
-- recipient a report said failed, matched to the sent message it answers,
-- and the teams whose do-not-contact now holds that address (source
-- 'bounce'). A report is read once: its rows are written with the hold.
SET LOCAL lock_timeout = '5s';

CREATE TABLE email_bounces (
    report_message_id UUID        NOT NULL,
    address           TEXT        NOT NULL CHECK (char_length(address) BETWEEN 3 AND 320),
    link_id           UUID        NOT NULL REFERENCES email_links (id) ON DELETE CASCADE,
    -- The sent message the report answers; kept when that mail is deleted.
    sent_message_id   UUID,
    -- The report's enhanced status code (5.1.1), when it gave one.
    status            TEXT        CHECK (char_length(status) <= 16),
    team_ids          UUID[]      NOT NULL,
    recorded_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (report_message_id, address)
);

CREATE INDEX email_bounces_link_idx ON email_bounces (link_id, recorded_at);

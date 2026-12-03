-- Mail and calendar connected through Composio connected accounts.
--
-- `email_link_composio_accounts` names the Composio connected account that
-- holds each toolkit's grant for a link: `gmail` and `googlecalendar` for a
-- Gmail link, `outlook` (mail and calendar) for an Outlook link. A link with
-- a row here is a Composio link: it has no push watches and polls instead.
-- Composio owns the grant; no secret is stored here.
--
-- `email_link_sync_policy` holds how often a Composio link polls. A NULL
-- interval means the default (3600 s). `next_poll_at` is when the Gmail poll
-- runs next; the other sync loops keep their own due columns and read only the
-- interval. `last_manual_at` throttles "Refresh now"; `last_success_at` is when
-- the Gmail poll last finished, shown as the last sync time.
--
-- Both tables are new and empty, so no lock or concurrent index is needed.
-- Each row is the link's own state and goes with it (ON DELETE CASCADE); the
-- Composio account is deleted remotely by the link teardown before the purge.
SET LOCAL lock_timeout = '5s';

CREATE TABLE email_link_composio_accounts (
    link_id              UUID NOT NULL REFERENCES email_links(id) ON DELETE CASCADE,
    toolkit              TEXT NOT NULL CHECK (toolkit IN ('gmail', 'googlecalendar', 'outlook')),
    connected_account_id TEXT NOT NULL UNIQUE,
    composio_user_id     TEXT NOT NULL,
    status               TEXT NOT NULL CHECK (status IN ('active', 'needs_reauth')),
    created_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (link_id, toolkit)
);

CREATE TABLE email_link_sync_policy (
    link_id              UUID PRIMARY KEY REFERENCES email_links(id) ON DELETE CASCADE,
    interval_seconds     INT CHECK (interval_seconds >= 60),
    next_poll_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    consecutive_failures INT NOT NULL DEFAULT 0,
    paused_reason        TEXT,
    last_manual_at       TIMESTAMPTZ,
    last_success_at      TIMESTAMPTZ
);

-- The Gmail poll claims due, unpaused links in due order.
CREATE INDEX email_link_sync_policy_due_idx
    ON email_link_sync_policy (next_poll_at)
    WHERE paused_reason IS NULL;

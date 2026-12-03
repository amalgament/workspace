-- Posts planned for social accounts (crates/content_scheduler). A post is
-- its owner's: it goes out through their connected accounts, only after
-- they approve it, and it goes when they are deleted.
CREATE TABLE scheduled_post (
    id UUID PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES "User" (id) ON DELETE CASCADE ON UPDATE CASCADE,
    -- Title, text, link, media document ids and per-platform text.
    content JSONB NOT NULL,
    -- One entry per account: platform, destination, status, the platform's
    -- id or reason, attempts.
    deliveries JSONB NOT NULL DEFAULT '[]',
    scheduled_at TIMESTAMPTZ,
    time_zone TEXT NOT NULL,
    status TEXT NOT NULL CHECK (
        status IN ('draft', 'scheduled', 'posting', 'posted', 'failed', 'canceled')
    ),
    approval TEXT NOT NULL DEFAULT 'not_asked' CHECK (
        approval IN ('not_asked', 'waiting', 'approved', 'declined')
    ),
    -- The held_action card asking the owner; no foreign key, since a card
    -- may be swept while the post keeps its history.
    approval_id UUID,
    error TEXT,
    revision INTEGER NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- A person's calendar and list.
CREATE INDEX scheduled_post_user_time ON scheduled_post (user_id, scheduled_at);

-- The scheduler's three scans, each over the few rows in that state.
CREATE INDEX scheduled_post_due ON scheduled_post (scheduled_at)
    WHERE status = 'scheduled';
CREATE INDEX scheduled_post_unasked ON scheduled_post (updated_at)
    WHERE status = 'scheduled' AND approval = 'not_asked';
CREATE INDEX scheduled_post_posting ON scheduled_post (updated_at)
    WHERE status = 'posting';

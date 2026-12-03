-- Site captures (crates/site_capture): a site the business controls,
-- rendered in a browser at desktop and phone width. The report is what the
-- AI tools return; each page keeps its rendered document (for ImportSite)
-- and scaled JPEG screenshots (for ComparePage). Screenshots at full size and
-- copied assets live in the person's own files, not here. Deleting the team
-- removes its captures.
CREATE TABLE site_captures (
    id uuid PRIMARY KEY,
    team_id uuid NOT NULL REFERENCES team (id) ON DELETE CASCADE,
    user_id text NOT NULL,
    report jsonb NOT NULL,
    -- [[address, text], ...] of the stylesheets the pages link.
    stylesheets jsonb NOT NULL DEFAULT '[]',
    created_at timestamptz NOT NULL
);

CREATE INDEX site_captures_team_id_idx ON site_captures (team_id);

CREATE TABLE site_capture_pages (
    capture_id uuid NOT NULL REFERENCES site_captures (id) ON DELETE CASCADE,
    page integer NOT NULL CHECK (page >= 0),
    document text NOT NULL,
    desktop_shot bytea NOT NULL,
    phone_shot bytea NOT NULL,
    PRIMARY KEY (capture_id, page)
);

-- Each business's browser time per UTC day: what renders in flight have set
-- aside plus what finished ones used. A render reserves its worst case here
-- with one conditional update before it starts, so concurrent renders can
-- not pass the daily limit together, and settles at what it used.
CREATE TABLE site_browser_days (
    team_id uuid NOT NULL REFERENCES team (id) ON DELETE CASCADE,
    day date NOT NULL,
    used_ms bigint NOT NULL CHECK (used_ms >= 0),
    PRIMARY KEY (team_id, day)
);

-- Each render's reservation: set aside in full before it starts, settled
-- once at what it used (`settled_at` set). One never settled within ten
-- minutes (a crashed render) is closed at its full amount by the next
-- reservation of its business. `site_browser_days` always counts open
-- reservations in full, so closing one never changes the day's total.
CREATE TABLE site_browser_reservations (
    id uuid PRIMARY KEY,
    team_id uuid NOT NULL REFERENCES team (id) ON DELETE CASCADE,
    day date NOT NULL,
    reserved_ms bigint NOT NULL CHECK (reserved_ms >= 0),
    used_ms bigint CHECK (used_ms >= 0 AND used_ms <= reserved_ms),
    settled_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT now(),
    CHECK ((used_ms IS NULL) = (settled_at IS NULL))
);

-- The sweep reads a business's open reservations.
CREATE INDEX site_browser_reservations_open_idx ON site_browser_reservations (team_id, created_at) WHERE settled_at IS NULL;

-- Each render's browser time, as used.
CREATE TABLE site_browser_use (
    id uuid PRIMARY KEY,
    team_id uuid NOT NULL REFERENCES team (id) ON DELETE CASCADE,
    user_id text NOT NULL,
    kind text NOT NULL CHECK (kind IN ('capture', 'compare')),
    browser_ms bigint NOT NULL CHECK (browser_ms >= 0),
    used_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX site_browser_use_team_used_at_idx ON site_browser_use (team_id, used_at);

-- The DNS TXT token a business adds to show it controls a site.
CREATE TABLE site_ownership_tokens (
    team_id uuid NOT NULL REFERENCES team (id) ON DELETE CASCADE,
    site text NOT NULL CHECK (site = lower(site) AND length(site) BETWEEN 3 AND 253),
    token text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (team_id, site)
);

-- Every ownership check, allowed or refused: who asked to capture what, and
-- why it was allowed or refused.
CREATE TABLE site_ownership_checks (
    id uuid PRIMARY KEY,
    team_id uuid NOT NULL REFERENCES team (id) ON DELETE CASCADE,
    user_id text NOT NULL,
    host text NOT NULL,
    outcome text NOT NULL CHECK (outcome IN ('connected_domain', 'dns_record', 'email_domain', 'refused')),
    detail text NOT NULL,
    checked_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX site_ownership_checks_team_checked_at_idx ON site_ownership_checks (team_id, checked_at);

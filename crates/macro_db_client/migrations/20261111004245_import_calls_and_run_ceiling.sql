-- Imports are free, but every call to a connected app costs us (Composio
-- bills each call, priced by app). Internal limits keep that bounded without
-- ever charging the person. Spend is in micro-dollars: each call adds its
-- app's price (`import::domain::models::calls`), so an expensive app reaches
-- a limit in fewer calls.
--
-- * import_calls_daily counts, per person, app and UTC day, every call any
--   import makes (`calls`, which mapped imports cap), what they cost
--   (`spent_micros`) and every import run started. One-click and reviewed
--   imports stop at a few starts per app per day.
-- * import_calls_daily.outside_spent_micros is the spend outside a run (a
--   single page import, a connection check), capped per day.
-- * import_org_spend_daily is every allowed call's spend by anyone in an
--   organization (the team, or the person when they have no team), so an
--   organization's imports stop at a daily ceiling across apps and people.
-- * import_run.spent_micros is the current run's spend, so one run stops at
--   a ceiling sized for a real full import. It resets when a run starts and
--   survives adoption by another process.
ALTER TABLE import_mapped_calls_daily RENAME TO import_calls_daily;
ALTER TABLE import_calls_daily
    RENAME CONSTRAINT import_mapped_calls_daily_pkey TO import_calls_daily_pkey;
ALTER TABLE import_calls_daily
    ADD COLUMN starts BIGINT NOT NULL DEFAULT 0 CHECK (starts >= 0),
    ADD COLUMN spent_micros BIGINT NOT NULL DEFAULT 0 CHECK (spent_micros >= 0),
    ADD COLUMN outside_spent_micros BIGINT NOT NULL DEFAULT 0
        CHECK (outside_spent_micros >= 0);

ALTER TABLE import_run
    ADD COLUMN spent_micros BIGINT NOT NULL DEFAULT 0 CHECK (spent_micros >= 0);

-- A mapped import's copy spends against the same per-run ceiling.
ALTER TABLE import_mapped_run
    ADD COLUMN spent_micros BIGINT NOT NULL DEFAULT 0 CHECK (spent_micros >= 0);

-- `account` is the team's id, or the person's user id when they have no
-- team; the two never collide (a uuid against `macro|...`). One small row per
-- account and day.
CREATE TABLE import_org_spend_daily (
    day          DATE   NOT NULL,
    account      TEXT   NOT NULL,
    spent_micros BIGINT NOT NULL DEFAULT 0 CHECK (spent_micros >= 0),
    PRIMARY KEY (day, account)
);

-- An organization that has never bought credits imports up to a lifetime
-- free allowance; this is its spend toward it. One row per account.
CREATE TABLE import_free_spend (
    account      TEXT   NOT NULL PRIMARY KEY,
    spent_micros BIGINT NOT NULL DEFAULT 0 CHECK (spent_micros >= 0)
);

-- Accounts the platform has said bought credits. A purchase never reverts,
-- so once seen it lifts the free allowance even while the platform cannot
-- be asked.
CREATE TABLE import_purchased_accounts (
    account TEXT        NOT NULL PRIMARY KEY,
    seen_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- Internal import limits that tripped, for us to read, once per day,
-- account, app and limit; the sweeper sends each to the operator.
-- `kind` is the `LimitKind` in snake case.
CREATE TABLE import_limit_trips (
    day        DATE        NOT NULL,
    account    TEXT        NOT NULL,
    source     TEXT        NOT NULL,
    kind       TEXT        NOT NULL,
    user_id    TEXT        NOT NULL,
    tripped_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    -- When the operator was told (an email through the platform).
    alerted_at TIMESTAMPTZ,
    PRIMARY KEY (day, account, source, kind)
);

-- Days on which all imports across every organization passed the tripwire,
-- with that day's calls and spend.
CREATE TABLE import_all_orgs_trips (
    day          DATE        NOT NULL PRIMARY KEY,
    calls        BIGINT      NOT NULL,
    spent_micros BIGINT      NOT NULL,
    tripped_at   TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    alerted_at   TIMESTAMPTZ
);

-- Composio-managed app calls each month against the plan's included 20,000
-- (imports, inbox polling and outside actions share them), once per month
-- and level (50 or 80 percent), for the operator.
CREATE TABLE composio_managed_call_alerts (
    month      DATE        NOT NULL,
    level      SMALLINT    NOT NULL CHECK (level IN (50, 80)),
    calls      BIGINT      NOT NULL,
    tripped_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    alerted_at TIMESTAMPTZ,
    PRIMARY KEY (month, level)
);

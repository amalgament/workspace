-- Sandbox machine time is paid from the session owner's prepaid credits, on the
-- same platform holds and settlement as AI usage (owner decision 2026-11-19:
-- every cost comes out of one credit bill).
--
-- A stretch is one running period of one managed sandbox. It is settled once,
-- as one platform message (its run id), on the minutes between `started_at`
-- and `stopped_at`, never more than its slices hold. Rows are billing records:
-- they outlive the session, so `session_id` is not a foreign key, and nothing
-- deletes them.
CREATE TABLE sandbox_time_stretch (
    run_id UUID PRIMARY KEY,
    session_id UUID NOT NULL,
    -- The session owner, whose organization pays; sent on each slice's hold.
    user_id TEXT NOT NULL,
    -- The provider's instance id, once it exists.
    instance_id TEXT,
    -- What one minute of this sandbox costs us, in nano-dollars.
    minute_cost_nanos BIGINT NOT NULL CHECK (minute_cost_nanos > 0),
    opened_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- When the provider started billing: set just before the create or start
    -- call. NULL while nothing has been asked of the provider.
    started_at TIMESTAMPTZ,
    -- The last time a harness saw the sandbox running. A stretch whose
    -- harness disappeared is settled on this.
    last_alive_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    stopped_at TIMESTAMPTZ,
    stop_reason TEXT,
    billed_minutes BIGINT CHECK (billed_minutes >= 0),
    -- Whether the sandbox's work was saved back (nothing uncommitted or
    -- unpushed) when it stopped. NULL: not checked, which the stopped-disk
    -- sweeper reads as unsaved.
    work_saved BOOLEAN,
    settled_at TIMESTAMPTZ,
    charged_minor BIGINT CHECK (charged_minor >= 0),
    CHECK ((settled_at IS NULL) = (charged_minor IS NULL)),
    CHECK (settled_at IS NULL OR stopped_at IS NOT NULL),
    CHECK ((stopped_at IS NULL) = (stop_reason IS NULL))
);

-- One running stretch per session: opening a new one closes the old first.
CREATE UNIQUE INDEX sandbox_time_stretch_open_session_idx
    ON sandbox_time_stretch (session_id)
    WHERE stopped_at IS NULL;

-- A session's stretches, newest first: the stopped-disk sweeper reads the
-- latest one per session.
CREATE INDEX sandbox_time_stretch_session_idx
    ON sandbox_time_stretch (session_id, opened_at DESC);

-- The reconcile scan: unsettled stretches, oldest heartbeat first.
CREATE INDEX sandbox_time_stretch_unsettled_idx
    ON sandbox_time_stretch (last_alive_at)
    WHERE settled_at IS NULL;

-- One prepaid slice of a stretch: a platform hold (an attempt of the
-- stretch's message) for `minutes` of running time.
CREATE TABLE sandbox_time_slice (
    slice_id UUID PRIMARY KEY,
    run_id UUID NOT NULL REFERENCES sandbox_time_stretch(run_id) ON DELETE RESTRICT,
    -- 0-based order in the stretch. Armed slices cover the stretch's minutes
    -- in this order, each its own `minutes`.
    ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
    minutes BIGINT NOT NULL CHECK (minutes > 0),
    organization_id UUID NOT NULL,
    reservation_id UUID NOT NULL UNIQUE,
    amount_minor BIGINT NOT NULL CHECK (amount_minor >= 0),
    max_provider_cost_micros BIGINT NOT NULL CHECK (max_provider_cost_micros > 0),
    -- Set for listed staff, whose time is held against their own daily cap
    -- and never charged, exactly as their AI is.
    staff_platform_user_id UUID,
    staff_day DATE,
    -- Whether the platform hold was armed. An unarmed hold is released at
    -- settlement and covers no time.
    armed BOOLEAN NOT NULL DEFAULT false,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (run_id, ordinal),
    CHECK ((staff_platform_user_id IS NULL) = (staff_day IS NULL)),
    CHECK ((staff_platform_user_id IS NULL) = (amount_minor > 0))
);

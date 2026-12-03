-- An action an agent asked to run that waits for the person's own approval
-- in the workspace (crates/held_approvals): single use, expiring, bound to the
-- person, the tool, the call's canonical arguments and what else it names
-- (a delete's exact rows) through `fingerprint`.
CREATE TABLE held_action (
    id uuid PRIMARY KEY,
    user_id text NOT NULL,
    tool text NOT NULL,
    arguments jsonb NOT NULL,
    binding jsonb NOT NULL,
    summary text NOT NULL,
    requester text,
    fingerprint text NOT NULL,
    status text NOT NULL CHECK (status IN ('pending', 'approved', 'declined', 'used', 'expired')),
    created_at timestamptz NOT NULL,
    expires_at timestamptz NOT NULL,
    decided_at timestamptz,
    used_at timestamptz
);

-- A repeated call finds its hold by person and fingerprint, newest first.
CREATE INDEX held_action_user_fingerprint_idx
    ON held_action (user_id, fingerprint, created_at DESC);

-- One active hold per person and call, so two identical calls at once never
-- make two holds (a hold whose time ran out is marked 'expired' first).
CREATE UNIQUE INDEX held_action_active_idx
    ON held_action (user_id, fingerprint)
    WHERE status IN ('pending', 'approved', 'declined');

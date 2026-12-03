-- Routine draft grants on shared connections (crates/pipedream_mcp,
-- SECURITY.md there).
--
-- A team member may let team routines (or one routine) create drafts in
-- their own mailbox through their connection, never send: mode
-- `routine_drafts`. Such a grant reaches routine runs only, never a person's
-- AI, so it lives beside the person grants instead of replacing them.
SET LOCAL lock_timeout = '1s';

ALTER TABLE connection_shares DROP CONSTRAINT connection_shares_mode_check;
ALTER TABLE connection_shares ADD CONSTRAINT connection_shares_mode_check
    CHECK (mode IN ('read_only', 'read_write', 'routine_drafts'));

-- The one routine a routine-drafts grant reaches; NULL reaches every
-- routine of the grantee. No foreign key: routines are another crate's, and
-- a deleted routine's grant reaches nothing.
ALTER TABLE connection_shares ADD COLUMN routine_id UUID;
ALTER TABLE connection_shares ADD CONSTRAINT connection_shares_routine_check
    CHECK (routine_id IS NULL OR mode = 'routine_drafts');

-- One live grant per connection, grantee, kind (people or routines) and
-- routine. The table is small (a few rows per connection), and the install
-- runs migrations with every service stopped, so the plain (not concurrent)
-- rebuild below blocks no live writer; its write lock lasts as long as the
-- build of a few-row index. Readers skip grants of a mode they do not know,
-- so an older build reading a routine grant leaves it out rather than fail.
DROP INDEX connection_shares_live_idx;
CREATE UNIQUE INDEX connection_shares_live_idx
    ON connection_shares (
        owner_id,
        app_slug,
        COALESCE(grantee_id, ''),
        (mode = 'routine_drafts'),
        COALESCE(routine_id, '00000000-0000-0000-0000-000000000000'::uuid)
    )
    WHERE revoked_at IS NULL;

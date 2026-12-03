-- Mailbox access stays inside one team.
--
-- A `macro_user_links` edge lets its primary user read the child user's inbox.
-- Connecting a mailbox from one team must never hand it to an account on
-- another team, or let one team's member reach another team's inbox, even when
-- the same person holds an account in each.
--
--   macro_users_share_team(actor, other)  the connect flows' question
--   macro_user_links_same_team()           the backstop on every new edge
--
-- Additive only: two functions and one trigger. No existing row is read,
-- changed or deleted. The trigger fires on INSERT and on an UPDATE of the user
-- columns, so rows written before this migration are never re-checked; an
-- existing cross-team edge stays until it is removed.
SET LOCAL lock_timeout = '5s';

-- Whether `other` belongs to the same team as `actor`, for deciding who owns
-- or may reach a mailbox `actor` connects. Strict: a user on no team shares
-- a team with nobody but itself. A promoted shared mailbox is on no team
-- itself; it belongs to the team its delegates are on, so it shares the
-- actor's team only when it has delegates and every one of them is on it.
CREATE FUNCTION macro_users_share_team(actor_id TEXT, other_id TEXT)
RETURNS BOOLEAN
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT CASE
        WHEN actor_id = other_id THEN TRUE
        WHEN EXISTS (
            SELECT 1 FROM promoted_shared_mailboxes mailbox
            WHERE mailbox.macro_id = other_id
        ) THEN
            EXISTS (
                SELECT 1 FROM team_user actor_team WHERE actor_team.user_id = actor_id
            )
            AND EXISTS (
                SELECT 1 FROM macro_user_links delegate
                WHERE delegate.child_macro_id = other_id
            )
            AND NOT EXISTS (
                SELECT 1
                FROM macro_user_links delegate
                LEFT JOIN team_user delegate_team
                  ON delegate_team.user_id = delegate.primary_macro_id
                WHERE delegate.child_macro_id = other_id
                  AND delegate_team.team_id IS DISTINCT FROM (
                      SELECT actor_team.team_id FROM team_user actor_team
                      WHERE actor_team.user_id = actor_id
                  )
            )
        ELSE COALESCE((
            SELECT actor_team.team_id = other_team.team_id
            FROM team_user actor_team, team_user other_team
            WHERE actor_team.user_id = actor_id
              AND other_team.user_id = other_id
        ), FALSE)
    END
$$;

-- Refuses a new edge between users on two different teams. Looser than
-- `macro_users_share_team` on purpose: an edge with a user on no team on
-- either side is allowed, because accounts made before teams, and test
-- fixtures, delegate without one. For a promoted shared mailbox the check is
-- against the mailbox's other delegates, so its delegates stay on one team.
-- `team_user_user_id_unique` makes each user's team a single value.
CREATE FUNCTION macro_user_links_same_team() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    primary_team UUID;
BEGIN
    SELECT team_id INTO primary_team
    FROM team_user WHERE user_id = NEW.primary_macro_id;

    IF primary_team IS NULL THEN
        RETURN NULL;
    END IF;

    IF EXISTS (
        SELECT 1 FROM promoted_shared_mailboxes mailbox
        WHERE mailbox.macro_id = NEW.child_macro_id
    ) THEN
        IF EXISTS (
            SELECT 1
            FROM macro_user_links delegate
            JOIN team_user delegate_team
              ON delegate_team.user_id = delegate.primary_macro_id
            WHERE delegate.child_macro_id = NEW.child_macro_id
              AND delegate.primary_macro_id <> NEW.primary_macro_id
              AND delegate_team.team_id <> primary_team
        ) THEN
            RAISE EXCEPTION 'mailbox access crosses teams'
                USING ERRCODE = 'check_violation',
                      CONSTRAINT = 'macro_user_links_same_team';
        END IF;
    ELSIF EXISTS (
        SELECT 1 FROM team_user child_team
        WHERE child_team.user_id = NEW.child_macro_id
          AND child_team.team_id <> primary_team
    ) THEN
        RAISE EXCEPTION 'mailbox access crosses teams'
            USING ERRCODE = 'check_violation',
                  CONSTRAINT = 'macro_user_links_same_team';
    END IF;

    RETURN NULL;
END
$$;

-- A constraint trigger runs after the row is written, so an
-- `INSERT ... ON CONFLICT DO NOTHING` that writes nothing is not checked.
CREATE CONSTRAINT TRIGGER macro_user_links_same_team
    AFTER INSERT OR UPDATE OF primary_macro_id, child_macro_id ON macro_user_links
    FOR EACH ROW EXECUTE FUNCTION macro_user_links_same_team();

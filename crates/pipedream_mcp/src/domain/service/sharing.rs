//! Shared connections: who may share a connection, with whom, and whether a
//! given call through a share may run. The rules are here, once; the store
//! only reads and writes rows. See the crate's `SECURITY.md`.
//!
//! [`authorize_connection_use`] is the one decision for "may principal P use
//! connection C for action A". Direct AI use calls it on every tool call
//! (through [`ShareGate`]); app and worker manifests are meant to call the
//! same function.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use uuid::Uuid;

use crate::domain::models::{
    ConnectionShare, MacroUserIdStr, PipedreamConnection, ShareGrantee, ShareMode, ShareUse,
    ShareUseCounts, SharedConnection, TeamMembership, UseOutcome,
};
use crate::domain::ports::{
    ActionMetadata, ConnectionShares, ConnectionStore, RoutineOwners, SupportRoles,
};

pub mod drafts;

#[cfg(test)]
mod test;

/// The most use-log rows one read returns.
pub const USE_LOG_LIMIT: u32 = 100;

/// How long use records are kept.
pub const USE_RETENTION_DAYS: i64 = 30;

/// Per-share limits, so a grantee or a looping agent cannot burn the
/// owner's provider quota. The owner's own calls are never limited.
/// Unmeasured starting values (review, 2026-11-13); tune from real use.
pub mod limits {
    //! The owner's provider quota is per connection, so the daily limits
    //! and one per-minute limit count every share of the connection
    //! together; a team share plus member shares never multiplies them.

    /// Calls through one share in any minute.
    pub const SHARE_PER_MINUTE: u32 = 30;
    /// Calls through all of one connection's shares in any minute.
    pub const CONNECTION_PER_MINUTE: u32 = 60;
    /// Calls through all of one connection's shares per UTC day.
    pub const CONNECTION_PER_DAY: u32 = 1_000;
    /// Of those, calls to actions the provider does not mark read-only.
    pub const CONNECTION_WRITES_PER_DAY: u32 = 100;
}

/// Whether one more call (a write unless `read_only`) fits [`limits`] given
/// the calls already counted. The store applies it inside the same atomic
/// step that records the call ([`ConnectionShares::reserve_use`]).
pub fn within_limits(counts: &ShareUseCounts, read_only: bool) -> bool {
    counts.last_minute < limits::SHARE_PER_MINUTE
        && counts.connection_last_minute < limits::CONNECTION_PER_MINUTE
        && counts.today < limits::CONNECTION_PER_DAY
        && (read_only || counts.writes_today < limits::CONNECTION_WRITES_PER_DAY)
}

/// Why a share could not be made or revoked.
#[derive(Debug, thiserror::Error)]
pub enum ShareError {
    /// The owner has no connection to the app.
    #[error("you have not connected this app")]
    NotConnected,
    /// The owner is on no team, so there is no one to share with.
    #[error("you can share a connection only with your team")]
    NoTeam,
    /// A staff support seat uses its own accounts and never shares into the
    /// team it supports, nor receives shares there.
    #[error("support seats cannot share connections or receive shared ones")]
    StaffSeat,
    /// The grantee is not on the owner's team.
    #[error("that person is not on your team")]
    NotTeamMember,
    /// A person cannot share with themselves.
    #[error("you already have this connection")]
    Yourself,
    /// No live grant of the owner's has that id.
    #[error("not found")]
    NotFound,
    /// Team routines can only be let into an app they can create drafts in.
    #[error("team routines can only be allowed to create drafts, and this app has no drafts")]
    NoDrafts,
    /// Whether someone is a support seat could not be checked; sharing
    /// refuses rather than guess.
    #[error("sharing could not be checked right now; try again shortly")]
    Unavailable(#[source] anyhow::Error),
    /// Anything else.
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

/// One proposed use: may `principal` run `action` on `owner`'s connection
/// to `app_slug`?
#[derive(Clone, Copy, Debug)]
pub struct ConnectionUse<'a> {
    /// Who is asking (the person the AI or worker acts for).
    pub principal: &'a MacroUserIdStr<'static>,
    /// The connection's owner.
    pub owner: &'a MacroUserIdStr<'static>,
    /// The connection's app.
    pub app_slug: &'a str,
    /// The provider action (tool slug) to run.
    pub action: &'a str,
}

/// A use that may run, and on which account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UseGrant {
    /// The principal's own connection.
    Own(PipedreamConnection),
    /// Someone else's connection through a share: the call runs on
    /// `shared.connection`, the owner's account.
    Shared {
        /// The share and the owner's connection.
        shared: SharedConnection,
        /// Whether the provider marks the action read-only.
        read_only: bool,
        /// The use recorded as pending before the call is sent, counted
        /// toward the share's limits; the caller sets its outcome.
        use_id: Uuid,
    },
}

/// Why a use may not run. The messages are shown to the person (through
/// their AI); none of them reveal anything the person could not see.
#[derive(Debug, thiserror::Error)]
pub enum UseRefusal {
    /// The principal's own connection is gone.
    #[error("this app is not connected")]
    NotConnected,
    /// No live share reaches the principal (never made, revoked, a team
    /// left, the connection gone or reconnected to another account).
    #[error("this connection is no longer shared with you")]
    NotShared,
    /// The share is view-only and the action is not known to be read-only.
    #[error("this connection is shared with you to view only, and {0} may make changes")]
    ReadOnly(String),
    /// The share used up one of its limits ([`limits`]).
    #[error("This shared connection has reached its limit for now.")]
    Limit,
    /// A routine asked a teammate's connection for something other than a
    /// draft: routines may only create drafts in a teammate's mailbox.
    #[error(
        "Nothing was sent: team routines can only create drafts in a teammate's {0}, and {1} is not a draft. Sending stays with the teammate."
    )]
    NotADraft(String, String),
    /// The teammate has not allowed this routine to create drafts in their
    /// app (never allowed, taken back, a team left, the app disconnected or
    /// reconnected to another account).
    #[error(
        "Nothing was sent: this teammate has not allowed team routines to create drafts in their {0}. They can allow it in Settings, Connections, {0}."
    )]
    NoRoutineShare(String),
    /// The routine the run's credential signs is not the caller's, or no
    /// longer exists.
    #[error("Nothing was sent: this routine is not one of yours, or it was deleted.")]
    NotYourRoutine,
    /// The call could not be recorded, so it was not sent.
    #[error("this call could not be recorded, so it was not sent; try again shortly")]
    NotRecorded,
    /// The decision could not be made; nothing ran.
    #[error("sharing could not be checked right now; try again shortly")]
    Unavailable(#[source] anyhow::Error),
}

/// `user`'s team, with `staff_seat` also set when the platform answers
/// their membership is support (a converted membership has no seat row).
/// The platform is asked only for someone on a team; its error is the
/// caller's error, so every use of this fails closed.
async fn team_member<S: ConnectionShares>(
    store: &S,
    roles: &dyn SupportRoles,
    user: &MacroUserIdStr<'static>,
) -> anyhow::Result<Option<TeamMembership>> {
    let Some(mut membership) = store.membership(user).await? else {
        return Ok(None);
    };
    if !membership.staff_seat {
        membership.staff_seat = roles.is_support(user).await?;
    }
    Ok(Some(membership))
}

/// Share `owner`'s connection to `app_slug` with `grantee` at `mode`,
/// replacing a live grant to the same grantee.
#[tracing::instrument(skip(store, roles), err, fields(owner = %owner, app = app_slug))]
pub async fn share_connection<S>(
    store: &S,
    roles: &dyn SupportRoles,
    owner: &MacroUserIdStr<'static>,
    app_slug: &str,
    grantee: ShareGrantee,
    mode: ShareMode,
    now: DateTime<Utc>,
) -> Result<ConnectionShare, ShareError>
where
    S: ConnectionStore + ConnectionShares,
    anyhow::Error: From<S::Err>,
{
    grant(store, roles, owner, app_slug, grantee, mode, None, now).await
}

/// Let the routines of `grantee` (the whole team's, or one member's), or
/// only routine `routine_id` among them, create drafts in `owner`'s own
/// mailbox on their connection to `app_slug`; never send. Replaces a live
/// routine grant to the same grantee and routine. The person's one-time,
/// revocable OK, given in their own session: "Let team routines create
/// drafts in your Outlook? They can't send."
#[tracing::instrument(skip(store, roles), err, fields(owner = %owner, app = app_slug))]
pub async fn share_for_routines<S>(
    store: &S,
    roles: &dyn SupportRoles,
    owner: &MacroUserIdStr<'static>,
    app_slug: &str,
    grantee: ShareGrantee,
    routine_id: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<ConnectionShare, ShareError>
where
    S: ConnectionStore + ConnectionShares,
    anyhow::Error: From<S::Err>,
{
    grant(
        store,
        roles,
        owner,
        app_slug,
        grantee,
        ShareMode::RoutineDrafts,
        routine_id,
        now,
    )
    .await
}

#[expect(clippy::too_many_arguments, reason = "the grant's fields, checked once")]
async fn grant<S>(
    store: &S,
    roles: &dyn SupportRoles,
    owner: &MacroUserIdStr<'static>,
    app_slug: &str,
    grantee: ShareGrantee,
    mode: ShareMode,
    routine_id: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<ConnectionShare, ShareError>
where
    S: ConnectionStore + ConnectionShares,
    anyhow::Error: From<S::Err>,
{
    if mode == ShareMode::RoutineDrafts && !drafts::app_has_drafts(app_slug) {
        return Err(ShareError::NoDrafts);
    }
    let routine_id = routine_id.filter(|_| mode == ShareMode::RoutineDrafts);
    let connection = store
        .load(owner, app_slug)
        .await
        .map_err(anyhow::Error::from)?
        .ok_or(ShareError::NotConnected)?;
    let team = team_member(store, roles, owner)
        .await
        .map_err(ShareError::Unavailable)?
        .ok_or(ShareError::NoTeam)?;
    if team.staff_seat {
        return Err(ShareError::StaffSeat);
    }
    if let ShareGrantee::Member(member) = &grantee {
        if member == owner {
            return Err(ShareError::Yourself);
        }
        let theirs = team_member(store, roles, member)
            .await
            .map_err(ShareError::Unavailable)?
            .filter(|theirs| theirs.team_id == team.team_id)
            .ok_or(ShareError::NotTeamMember)?;
        if theirs.staff_seat {
            return Err(ShareError::StaffSeat);
        }
    }
    let share = ConnectionShare {
        id: Uuid::now_v7(),
        owner_id: owner.clone(),
        app_slug: app_slug.to_owned(),
        account_id: connection.account_id,
        team_id: team.team_id,
        grantee,
        mode,
        routine_id,
        granted_by: owner.clone(),
        created_at: now,
        revoked_at: None,
    };
    store.insert_share(&share).await?;
    Ok(share)
}

/// Revoke `owner`'s grant `share_id`. Only the owner revokes; anyone else's
/// id is not found.
#[tracing::instrument(skip(store), err, fields(owner = %owner))]
pub async fn revoke_share<S: ConnectionShares>(
    store: &S,
    owner: &MacroUserIdStr<'static>,
    share_id: Uuid,
    now: DateTime<Utc>,
) -> Result<(), ShareError> {
    if store.revoke_share(owner, share_id, now).await? {
        Ok(())
    } else {
        Err(ShareError::NotFound)
    }
}

/// The live grants on `owner`'s connection to `app_slug` that still reach
/// someone: the connection's current account, the owner's current team,
/// and a member grantee still on it.
#[tracing::instrument(skip(store, roles), err, fields(owner = %owner, app = app_slug))]
pub async fn connection_shares<S>(
    store: &S,
    roles: &dyn SupportRoles,
    owner: &MacroUserIdStr<'static>,
    app_slug: &str,
) -> anyhow::Result<Vec<ConnectionShare>>
where
    S: ConnectionStore + ConnectionShares,
    anyhow::Error: From<S::Err>,
{
    let Some(connection) = store.load(owner, app_slug).await? else {
        return Ok(Vec::new());
    };
    let Some(team) = store.membership(owner).await? else {
        return Ok(Vec::new());
    };
    let mut reaching = Vec::new();
    for share in store.live_shares_of(owner, app_slug).await? {
        if share.account_id != connection.account_id || share.team_id != team.team_id {
            continue;
        }
        if let ShareGrantee::Member(member) = &share.grantee {
            let theirs = team_member(store, roles, member).await?;
            if !theirs.is_some_and(|theirs| reaches(&theirs, share.team_id)) {
                continue;
            }
        }
        reaching.push(share);
    }
    Ok(reaching)
}

/// Whether a share made to `team_id` may reach a person with `membership`.
fn reaches(membership: &TeamMembership, team_id: Uuid) -> bool {
    membership.team_id == team_id && !membership.staff_seat
}

/// Every share reaching `grantee` that may be used now, one per owner and
/// app (the most permissive), whether or not the grantee also connected the
/// app themselves. Each is checked against the owner's current team and
/// live connection.
async fn usable_shares<S>(
    store: &S,
    roles: &dyn SupportRoles,
    grantee: &MacroUserIdStr<'static>,
) -> anyhow::Result<Vec<SharedConnection>>
where
    S: ConnectionStore + ConnectionShares,
    anyhow::Error: From<S::Err>,
{
    let Some(team) = team_member(store, roles, grantee).await? else {
        return Ok(Vec::new());
    };
    if team.staff_seat {
        return Ok(Vec::new());
    }
    let mut owners: HashMap<String, Option<TeamMembership>> = HashMap::new();
    let mut usable: Vec<SharedConnection> = Vec::new();
    for share in store.live_shares_reaching(grantee, team.team_id).await? {
        // A routine-drafts grant reaches routine runs only, never a
        // person's AI ([`authorize_routine_draft`]).
        if &share.owner_id == grantee
            || share.team_id != team.team_id
            || !share.mode.reaches_people()
        {
            continue;
        }
        let owner_team = match owners.get(share.owner_id.as_ref()) {
            Some(known) => *known,
            None => {
                let looked_up = team_member(store, roles, &share.owner_id).await?;
                owners.insert(share.owner_id.to_string(), looked_up);
                looked_up
            }
        };
        if !owner_team.is_some_and(|owner_team| reaches(&owner_team, share.team_id)) {
            continue;
        }
        let Some(connection) = store.load(&share.owner_id, &share.app_slug).await? else {
            continue;
        };
        if !connection.enabled || connection.account_id != share.account_id {
            continue;
        }
        match usable.iter_mut().find(|seen| {
            seen.connection.user_id == share.owner_id && seen.connection.app_slug == share.app_slug
        }) {
            Some(seen) if share.mode > seen.mode => {
                seen.mode = share.mode;
                seen.share_id = share.id;
            }
            Some(_) => {}
            None => usable.push(SharedConnection {
                share_id: share.id,
                connection,
                mode: share.mode,
            }),
        }
    }
    Ok(usable)
}

/// The connections shared with `grantee` that their AI loads: one per app,
/// the earliest shared winning when several teammates share the same app,
/// and none for an app the grantee connected themselves (their own wins).
#[tracing::instrument(skip(store, roles), err, fields(grantee = %grantee))]
pub async fn shared_with<S>(
    store: &S,
    roles: &dyn SupportRoles,
    grantee: &MacroUserIdStr<'static>,
) -> anyhow::Result<Vec<SharedConnection>>
where
    S: ConnectionStore + ConnectionShares,
    anyhow::Error: From<S::Err>,
{
    let own: Vec<String> = store
        .list(grantee)
        .await?
        .into_iter()
        .map(|connection| connection.app_slug)
        .collect();
    let mut chosen: Vec<SharedConnection> = Vec::new();
    for shared in usable_shares(store, roles, grantee).await? {
        if own.contains(&shared.connection.app_slug)
            || chosen
                .iter()
                .any(|seen| seen.connection.app_slug == shared.connection.app_slug)
        {
            continue;
        }
        chosen.push(shared);
    }
    Ok(chosen)
}

/// Every connection `grantee` may use, app by app: their own enabled ones
/// and every usable share (one per owner and app, the most permissive),
/// including shares of apps they connected themselves. For hosts that let
/// the person choose the account; [`shared_with`] is the choice made for
/// them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsableConnections {
    /// The grantee's own enabled connections.
    pub own: Vec<PipedreamConnection>,
    /// Every usable share reaching them.
    pub shared: Vec<SharedConnection>,
}

/// See [`UsableConnections`].
#[tracing::instrument(skip(store, roles), err, fields(grantee = %grantee))]
pub async fn usable_connections<S>(
    store: &S,
    roles: &dyn SupportRoles,
    grantee: &MacroUserIdStr<'static>,
) -> anyhow::Result<UsableConnections>
where
    S: ConnectionStore + ConnectionShares,
    anyhow::Error: From<S::Err>,
{
    let own = store
        .list(grantee)
        .await?
        .into_iter()
        .filter(|connection| connection.enabled)
        .collect();
    Ok(UsableConnections {
        own,
        shared: usable_shares(store, roles, grantee).await?,
    })
}

/// Decide whether `request` may run, checked fresh on every call: a
/// revocation, a team or role change, a disconnect or a reconnect takes
/// effect on the next call. A view-only share runs only actions the
/// provider marks read-only; an action it says nothing about counts as a
/// write. Every share is held to [`limits`]; the owner's own use is not.
/// A shared call it allows is already recorded as pending (its
/// [`UseGrant::Shared::use_id`]); the caller finishes it with the outcome.
#[tracing::instrument(
    skip(store, metadata, roles, request),
    err,
    fields(principal = %request.principal, owner = %request.owner, app = request.app_slug, action = request.action)
)]
pub async fn authorize_connection_use<S, M>(
    store: &S,
    metadata: &M,
    roles: &dyn SupportRoles,
    request: ConnectionUse<'_>,
) -> Result<UseGrant, UseRefusal>
where
    S: ConnectionStore + ConnectionShares,
    M: ActionMetadata,
    anyhow::Error: From<S::Err>,
{
    let unavailable = |error: anyhow::Error| UseRefusal::Unavailable(error);
    if request.principal == request.owner {
        return store
            .load(request.owner, request.app_slug)
            .await
            .map_err(|error| unavailable(error.into()))?
            .filter(|connection| connection.enabled)
            .map(UseGrant::Own)
            .ok_or(UseRefusal::NotConnected);
    }
    // A principal with their own connection may still use a share they
    // chose by name (owner decision 2026-11-20): the teammate's account can
    // reach what theirs cannot. Hosts that pick for them never offer it
    // ([`shared_with`] drops apps they connected).
    let shared = usable_shares(store, roles, request.principal)
        .await
        .map_err(unavailable)?
        .into_iter()
        .find(|shared| {
            &shared.connection.user_id == request.owner
                && shared.connection.app_slug == request.app_slug
        })
        .ok_or(UseRefusal::NotShared)?;
    // Unknown, or unanswerable, counts as a write.
    let read_only = metadata
        .read_only(request.app_slug, request.action)
        .await
        .inspect_err(|error| tracing::warn!(error = ?error, "action metadata unavailable"))
        .ok()
        .flatten()
        == Some(true);
    if shared.mode == ShareMode::ReadOnly && !read_only {
        return Err(UseRefusal::ReadOnly(request.action.to_owned()));
    }
    // The use is counted and recorded pending in one atomic step, before
    // anything is sent: concurrent calls can never together pass a limit,
    // and a call is on record before it reaches the app.
    let pending = use_record(
        &shared,
        request.principal,
        request.action,
        read_only,
        UseOutcome::Pending,
    );
    let now = pending.used_at;
    let day_start = now
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .map(|start| start.and_utc())
        .unwrap_or(now);
    match store
        .reserve_use(&pending, now - Duration::minutes(1), day_start)
        .await
    {
        Ok(true) => Ok(UseGrant::Shared {
            shared,
            read_only,
            use_id: pending.id,
        }),
        Ok(false) => Err(UseRefusal::Limit),
        Err(error) => {
            tracing::error!(error = ?error, "could not record a shared connection call");
            Err(UseRefusal::NotRecorded)
        }
    }
}

/// One proposed routine use of a teammate's connection: may routine
/// `routine_id`, owned by `routine_owner`, run `action` on `member`'s
/// connection to `app_slug`?
#[derive(Clone, Copy, Debug)]
pub struct RoutineDraftUse<'a> {
    /// The routine's owner, whose run asks (the run's signed credential).
    pub routine_owner: &'a MacroUserIdStr<'static>,
    /// The routine whose run asks (signed in the run's credential).
    pub routine_id: Uuid,
    /// The teammate whose connection the routine names.
    pub member: &'a MacroUserIdStr<'static>,
    /// The connection's app.
    pub app_slug: &'a str,
    /// The provider action (tool slug) to run.
    pub action: &'a str,
}

/// Decide whether a routine run may create a draft in a teammate's own
/// mailbox, checked fresh on every call. The routine must exist and belong
/// to `routine_owner` ([`RoutineOwners`]). Only actions in [`drafts`] run, on
/// the routine owner's own connection or through a live
/// [`ShareMode::RoutineDrafts`] grant of `member`'s that reaches the
/// routine: to the team or to the routine's owner, for every routine or
/// this one, both people on the grant's team, neither a support seat, the
/// connection enabled and on the account it was granted for. A call through
/// a grant is held to [`limits`] and recorded pending before it is sent,
/// with the routine's owner as the grantee; the caller finishes it.
#[tracing::instrument(
    skip(store, roles, routines, request),
    err,
    fields(routine_id = %request.routine_id, app = request.app_slug, action = request.action)
)]
pub async fn authorize_routine_draft<S>(
    store: &S,
    roles: &dyn SupportRoles,
    routines: &dyn RoutineOwners,
    request: RoutineDraftUse<'_>,
) -> Result<UseGrant, UseRefusal>
where
    S: ConnectionStore + ConnectionShares,
    anyhow::Error: From<S::Err>,
{
    let unavailable = |error: anyhow::Error| UseRefusal::Unavailable(error);
    let app_name = drafts::app_name(request.app_slug);
    if !drafts::is_draft_action(request.app_slug, request.action) {
        return Err(UseRefusal::NotADraft(
            app_name.to_owned(),
            request.action.to_owned(),
        ));
    }
    // The signed routine must exist and be the caller's own: a one-routine
    // grant then matches only that routine of that owner.
    let owner = routines
        .owner_of(request.routine_id)
        .await
        .map_err(unavailable)?;
    if owner.as_ref() != Some(request.routine_owner) {
        return Err(UseRefusal::NotYourRoutine);
    }
    if request.member == request.routine_owner {
        return store
            .load(request.member, request.app_slug)
            .await
            .map_err(|error| unavailable(error.into()))?
            .filter(|connection| connection.enabled)
            .map(UseGrant::Own)
            .ok_or(UseRefusal::NotConnected);
    }
    let refused = || UseRefusal::NoRoutineShare(app_name.to_owned());
    let asker = team_member(store, roles, request.routine_owner)
        .await
        .map_err(unavailable)?
        .ok_or_else(refused)?;
    let theirs = team_member(store, roles, request.member)
        .await
        .map_err(unavailable)?
        .ok_or_else(refused)?;
    if !reaches(&asker, theirs.team_id) || theirs.staff_seat {
        return Err(refused());
    }
    let connection = store
        .load(request.member, request.app_slug)
        .await
        .map_err(|error| unavailable(error.into()))?
        .filter(|connection| connection.enabled)
        .ok_or_else(refused)?;
    let share = store
        .live_shares_of(request.member, request.app_slug)
        .await
        .map_err(unavailable)?
        .into_iter()
        .find(|share| {
            share.mode == ShareMode::RoutineDrafts
                && share.account_id == connection.account_id
                && share.team_id == theirs.team_id
                && share.routine_id.is_none_or(|only| only == request.routine_id)
                && match &share.grantee {
                    ShareGrantee::Team => true,
                    ShareGrantee::Member(member) => member == request.routine_owner,
                }
        })
        .ok_or_else(refused)?;
    let shared = SharedConnection {
        share_id: share.id,
        connection,
        mode: share.mode,
    };
    // Creating a draft changes the mailbox, so it counts as a write.
    let pending = use_record(
        &shared,
        request.routine_owner,
        request.action,
        false,
        UseOutcome::Pending,
    );
    let now = pending.used_at;
    let day_start = now
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .map(|start| start.and_utc())
        .unwrap_or(now);
    match store
        .reserve_use(&pending, now - Duration::minutes(1), day_start)
        .await
    {
        Ok(true) => Ok(UseGrant::Shared {
            shared,
            read_only: false,
            use_id: pending.id,
        }),
        Ok(false) => Err(UseRefusal::Limit),
        Err(error) => {
            tracing::error!(error = ?error, "could not record a routine draft call");
            Err(UseRefusal::NotRecorded)
        }
    }
}

/// The gate a toolset holding shared connections calls on every call.
/// Object-safe (`async_trait`) so hosts hold it as `Arc<dyn ShareGate>`
/// without naming the store and provider types.
#[async_trait::async_trait]
pub trait ShareGate: Send + Sync {
    /// See [`shared_with`].
    async fn shared_with(
        &self,
        grantee: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<Vec<SharedConnection>>;

    /// See [`usable_connections`]. Gates that only serve a host's own
    /// choice ([`Self::shared_with`]) need not offer it: the default
    /// refuses, so a host relying on it fails closed.
    async fn usable(&self, grantee: &MacroUserIdStr<'static>) -> anyhow::Result<UsableConnections> {
        let _ = grantee;
        anyhow::bail!("this sharing gate does not list every usable connection")
    }

    /// See [`authorize_connection_use`].
    async fn authorize(&self, request: ConnectionUse<'_>) -> Result<UseGrant, UseRefusal>;

    /// Set the outcome of a call [`Self::authorize`] recorded as pending;
    /// a failure is logged (the row stays pending, which still counts
    /// toward the share's limits).
    async fn finish(&self, id: Uuid, outcome: UseOutcome);

    /// Record one use through a share, best effort: a refusal. A failure
    /// is logged, never the caller's error.
    async fn record(&self, record: ShareUse);
}

/// [`ShareGate`] over the connection store and the provider's action
/// metadata.
pub struct ConnectionSharing<S, M> {
    store: Arc<S>,
    metadata: Arc<M>,
    roles: Arc<dyn SupportRoles>,
}

impl<S, M> ConnectionSharing<S, M> {
    /// Build the gate.
    pub fn new(store: Arc<S>, metadata: Arc<M>, roles: Arc<dyn SupportRoles>) -> Self {
        Self {
            store,
            metadata,
            roles,
        }
    }
}

#[async_trait::async_trait]
impl<S, M> ShareGate for ConnectionSharing<S, M>
where
    S: ConnectionStore + ConnectionShares,
    M: ActionMetadata,
    anyhow::Error: From<S::Err>,
{
    async fn shared_with(
        &self,
        grantee: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<Vec<SharedConnection>> {
        shared_with(self.store.as_ref(), self.roles.as_ref(), grantee).await
    }

    async fn usable(&self, grantee: &MacroUserIdStr<'static>) -> anyhow::Result<UsableConnections> {
        usable_connections(self.store.as_ref(), self.roles.as_ref(), grantee).await
    }

    async fn authorize(&self, request: ConnectionUse<'_>) -> Result<UseGrant, UseRefusal> {
        authorize_connection_use(
            self.store.as_ref(),
            self.metadata.as_ref(),
            self.roles.as_ref(),
            request,
        )
        .await
    }

    async fn finish(&self, id: Uuid, outcome: UseOutcome) {
        let _ = self.store.finish_use(id, outcome).await.inspect_err(
            |error| tracing::error!(error = ?error, "could not finish a shared connection use"),
        );
    }

    async fn record(&self, record: ShareUse) {
        let _ = self.store.record_use(&record).await.inspect_err(
            |error| tracing::error!(error = ?error, "could not record a shared connection use"),
        );
    }
}

/// A use record for `outcome` of `tool` through `shared`, by `grantee`, now.
pub fn use_record(
    shared: &SharedConnection,
    grantee: &MacroUserIdStr<'static>,
    tool: &str,
    read_only: bool,
    outcome: UseOutcome,
) -> ShareUse {
    ShareUse {
        id: Uuid::now_v7(),
        share_id: Some(shared.share_id),
        owner_id: shared.connection.user_id.clone(),
        app_slug: shared.connection.app_slug.clone(),
        account_id: shared.connection.account_id.clone(),
        grantee_id: grantee.clone(),
        tool: tool.to_owned(),
        read_only,
        outcome,
        used_at: Utc::now(),
    }
}

/// Delete use records older than [`USE_RETENTION_DAYS`]; returns how many.
#[tracing::instrument(skip(store), err)]
pub async fn prune_share_uses<S: ConnectionShares>(
    store: &S,
    now: DateTime<Utc>,
) -> anyhow::Result<u64> {
    store
        .delete_uses_before(now - Duration::days(USE_RETENTION_DAYS))
        .await
}

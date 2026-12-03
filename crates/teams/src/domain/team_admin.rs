//! Team administration for agents: invite, re-role and remove members and
//! change team settings, as a team owner or admin.
//!
//! Writes go through the service that owns team billing and events (the
//! [`TeamAdminWrites`] port), acting as the admin, so they run the same
//! domain calls as the team settings page. This service adds the guards an
//! agent needs before it writes: support seats are never members to manage,
//! the owner is never removed or re-roled, and a person on another team is
//! not invited (a user belongs to one team).
//!
//! Changes that grant access need a person's approval: inviting someone
//! outside the team's own email domain, making someone an admin, turning on
//! domain auto-join, and removing a member. A [`Approval::Direct`] call
//! refuses them with [`TeamAdminError::NeedsApproval`]; the hosts offer them
//! only behind a review the person answers, or as a settings link.

use entity_access::domain::models::{AdminTeamRole, EntityAccessReceipt};
use macro_user_id::{email::Email, email::ReadEmailParts, user_id::MacroUserIdStr};

use crate::domain::model::{
    STAFF_SUPPORT_SEAT_REFUSAL, TeamError, TeamRole, TeamWithMembers, is_generic_email_domain,
    is_staff_support_seat_domain,
};

#[cfg(test)]
mod test;

/// A role an admin may give a member. The owner role is never given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignableTeamRole {
    /// Can manage members and team settings.
    Admin,
    /// A regular member.
    Member,
}

impl From<AssignableTeamRole> for TeamRole {
    fn from(role: AssignableTeamRole) -> Self {
        match role {
            AssignableTeamRole::Admin => TeamRole::Admin,
            AssignableTeamRole::Member => TeamRole::Member,
        }
    }
}

/// What inviting someone did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InviteMemberOutcome {
    /// A new invite was sent.
    Invited,
    /// The address already had a pending invite; nothing was sent.
    AlreadyInvited,
    /// The person is already on this team.
    AlreadyMember,
}

/// Team settings to change. A `None` field is left as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TeamSettingsUpdate {
    /// The new team name.
    pub name: Option<String>,
    /// Whether people who sign up with the owner's email domain join the
    /// team automatically.
    pub auto_join_domain: Option<bool>,
}

/// Team settings after a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamSettings {
    /// The team name.
    pub name: String,
    /// The email domain new users auto-join from, when auto-join is on.
    pub auto_join_domain: Option<String>,
}

/// Whether a person approved the change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    /// The agent acts on its own: changes that grant access are refused.
    Direct,
    /// A person reviewed and approved this change.
    ApprovedByPerson,
}

/// A change that grants access, so needs a person's approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccessChange {
    /// Invite someone outside the team's own email domain.
    InviteOutsideDomain {
        /// The address to invite.
        email: String,
    },
    /// Make a member an admin.
    MakeAdmin {
        /// The member.
        user_id: MacroUserIdStr<'static>,
    },
    /// Remove a member.
    RemoveMember {
        /// The member.
        user_id: MacroUserIdStr<'static>,
    },
    /// Turn on domain auto-join.
    TurnOnAutoJoin,
}

/// The kind of [`AccessChange`], for messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessChangeKind {
    /// See [`AccessChange::InviteOutsideDomain`].
    InviteOutsideDomain,
    /// See [`AccessChange::MakeAdmin`].
    MakeAdmin,
    /// See [`AccessChange::RemoveMember`].
    RemoveMember,
    /// See [`AccessChange::TurnOnAutoJoin`].
    TurnOnAutoJoin,
}

impl std::fmt::Display for AccessChangeKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InviteOutsideDomain => "Inviting someone outside the team's email domain",
            Self::MakeAdmin => "Making someone an admin",
            Self::RemoveMember => "Removing a member",
            Self::TurnOnAutoJoin => "Turning on domain auto-join",
        })
    }
}

/// Errors from [`TeamAdminService`].
#[derive(Debug, thiserror::Error)]
pub enum TeamAdminError {
    /// The address could not be parsed.
    #[error("invalid email address")]
    InvalidEmail,
    /// The team name is blank.
    #[error("the team name cannot be blank")]
    BlankTeamName,
    /// The target is an Amalgament staff support seat, which is not a team
    /// member to manage.
    #[error("{}", STAFF_SUPPORT_SEAT_REFUSAL)]
    StaffSupportSeat,
    /// The target is the team owner.
    #[error("the team owner cannot be removed or have their role changed")]
    TeamOwner,
    /// The target is not a member of the caller's team.
    #[error("that user is not a member of this team")]
    NotAMember,
    /// The person already belongs to another team. A user belongs to at
    /// most one team, the same rule joining by invite link enforces.
    #[error("that person is already on another team")]
    AlreadyInAnotherTeam,
    /// The change grants access, so a person must approve it.
    #[error("{0} needs a person's approval")]
    NeedsApproval(AccessChangeKind),
    /// The team service refused the change; the message says why.
    #[error("{0}")]
    Refused(String),
    /// Team changes cannot be made from this host.
    #[error("team changes are not available here")]
    Unavailable,
    /// Reading the team failed.
    #[error("unable to read the team")]
    Team(#[from] TeamError),
    /// The write failed for a reason other than a refusal.
    #[error("the team change failed")]
    Write(#[source] anyhow::Error),
}

/// Team reads the guards need.
pub trait TeamAdminReads: Send + Sync + 'static {
    /// The team with its members, owner included.
    fn team_with_members(
        &self,
        team_id: &uuid::Uuid,
    ) -> impl Future<Output = Result<TeamWithMembers, TeamError>> + Send;

    /// Ids of the teams the user belongs to.
    fn user_team_ids(
        &self,
        user_id: &MacroUserIdStr<'_>,
    ) -> impl Future<Output = Result<Vec<uuid::Uuid>, TeamError>> + Send;

    /// Whether the user is a staff support seat (`amalgament_staff_seat`).
    fn is_staff_support_seat(
        &self,
        user_id: &MacroUserIdStr<'_>,
    ) -> impl Future<Output = Result<bool, TeamError>> + Send;
}

/// Team writes made as `acting` admin through the service that owns team
/// billing, events and notifications. That service checks the admin's role
/// again and refuses owner changes on its own.
pub trait TeamAdminWrites: Send + Sync + 'static {
    /// Invite `email`. True when a new invite was sent, false when the
    /// address already had one.
    fn invite(
        &self,
        acting: &MacroUserIdStr<'_>,
        email: &str,
    ) -> impl Future<Output = Result<bool, TeamAdminError>> + Send;

    /// Give a member a role.
    fn set_role(
        &self,
        acting: &MacroUserIdStr<'_>,
        user_id: &MacroUserIdStr<'_>,
        role: AssignableTeamRole,
    ) -> impl Future<Output = Result<(), TeamAdminError>> + Send;

    /// Remove a member from the team.
    fn remove(
        &self,
        acting: &MacroUserIdStr<'_>,
        user_id: &MacroUserIdStr<'_>,
    ) -> impl Future<Output = Result<(), TeamAdminError>> + Send;

    /// Rename the team.
    fn rename(
        &self,
        acting: &MacroUserIdStr<'_>,
        name: &str,
    ) -> impl Future<Output = Result<(), TeamAdminError>> + Send;

    /// Toggle domain auto-join. Returns the auto-join domain afterwards.
    fn toggle_auto_join_domain(
        &self,
        acting: &MacroUserIdStr<'_>,
    ) -> impl Future<Output = Result<Option<String>, TeamAdminError>> + Send;
}

/// Team administration as a team owner or admin.
pub trait TeamAdminService: Send + Sync + 'static {
    /// Invite someone to the team by email. Outside the team's own email
    /// domain this needs [`Approval::ApprovedByPerson`].
    fn invite_member(
        &self,
        receipt: &EntityAccessReceipt<AdminTeamRole>,
        email: &str,
        approval: Approval,
    ) -> impl Future<Output = Result<InviteMemberOutcome, TeamAdminError>> + Send;

    /// Make a member an admin or a regular member. Making an admin needs
    /// [`Approval::ApprovedByPerson`].
    fn set_member_role(
        &self,
        receipt: &EntityAccessReceipt<AdminTeamRole>,
        user_id: &MacroUserIdStr<'_>,
        role: AssignableTeamRole,
        approval: Approval,
    ) -> impl Future<Output = Result<(), TeamAdminError>> + Send;

    /// Remove a member from the team. Needs [`Approval::ApprovedByPerson`].
    fn remove_member(
        &self,
        receipt: &EntityAccessReceipt<AdminTeamRole>,
        user_id: &MacroUserIdStr<'_>,
        approval: Approval,
    ) -> impl Future<Output = Result<(), TeamAdminError>> + Send;

    /// Change the team name or domain auto-join. Turning auto-join on needs
    /// [`Approval::ApprovedByPerson`]; nothing is written when it is refused.
    fn update_settings(
        &self,
        receipt: &EntityAccessReceipt<AdminTeamRole>,
        update: TeamSettingsUpdate,
        approval: Approval,
    ) -> impl Future<Output = Result<TeamSettings, TeamAdminError>> + Send;

    /// Check an access change the way applying it would, without writing,
    /// so a person is only asked to approve a change that can go through.
    fn check_access_change(
        &self,
        receipt: &EntityAccessReceipt<AdminTeamRole>,
        change: &AccessChange,
    ) -> impl Future<Output = Result<(), TeamAdminError>> + Send;
}

/// What an invite will do, once checked.
enum InvitePlan {
    /// The person is already on this team.
    AlreadyMember,
    /// Send an invite to this lowercased address.
    Send { email: String, outside_domain: bool },
}

/// [`TeamAdminService`] over team reads and admin writes.
pub struct TeamAdminServiceImpl<R, W> {
    reads: R,
    writes: W,
}

impl<R, W> TeamAdminServiceImpl<R, W>
where
    R: TeamAdminReads,
    W: TeamAdminWrites,
{
    /// Create the service.
    pub fn new(reads: R, writes: W) -> Self {
        Self { reads, writes }
    }

    /// The team the receipt is for and the admin acting on it.
    fn team_and_actor(
        receipt: &EntityAccessReceipt<AdminTeamRole>,
    ) -> Result<(uuid::Uuid, &MacroUserIdStr<'static>), TeamAdminError> {
        let team_id = uuid::Uuid::parse_str(&receipt.entity().entity_id)
            .map_err(|_| TeamError::TeamDoesNotExist)?;
        let actor = receipt.get_authenticated_user().map_err(TeamError::from)?;
        Ok((team_id, actor))
    }

    async fn ensure_not_seat(&self, user_id: &MacroUserIdStr<'_>) -> Result<(), TeamAdminError> {
        if is_staff_support_seat_domain(user_id.email_part().domain_part())
            || self.reads.is_staff_support_seat(user_id).await?
        {
            return Err(TeamAdminError::StaffSupportSeat);
        }
        Ok(())
    }

    /// Refuse a seat, the owner, or someone not on the team.
    async fn ensure_manageable_member(
        &self,
        team_id: &uuid::Uuid,
        user_id: &MacroUserIdStr<'_>,
    ) -> Result<(), TeamAdminError> {
        self.ensure_not_seat(user_id).await?;
        let team = self.reads.team_with_members(team_id).await?;
        if team.team.owner_id().eq_ignore_ascii_case(user_id.as_ref()) {
            return Err(TeamAdminError::TeamOwner);
        }
        if !team.members.iter().any(|member| {
            member
                .user_id
                .as_ref()
                .eq_ignore_ascii_case(user_id.as_ref())
        }) {
            return Err(TeamAdminError::NotAMember);
        }
        Ok(())
    }

    /// Check an invite: a valid address, not a seat, not on another team,
    /// and whether it is outside the team's own domain (the owner's email
    /// domain; a personal provider such as gmail.com is no team's own).
    async fn plan_invite(
        &self,
        team_id: &uuid::Uuid,
        email: &str,
    ) -> Result<InvitePlan, TeamAdminError> {
        let email = email.trim();
        // Printable ASCII only: no control, bidirectional or look-alike
        // characters that could hide who is being invited.
        if !email.chars().all(|c| c.is_ascii_graphic()) {
            return Err(TeamAdminError::InvalidEmail);
        }
        let email = Email::parse_from_str(email)
            .map_err(|_| TeamAdminError::InvalidEmail)?
            .lowercase();
        let invitee = MacroUserIdStr::try_from_email(email.email_str())
            .map_err(|_| TeamAdminError::InvalidEmail)?;
        self.ensure_not_seat(&invitee).await?;

        let teams = self.reads.user_team_ids(&invitee).await?;
        if teams.contains(team_id) {
            return Ok(InvitePlan::AlreadyMember);
        }
        if !teams.is_empty() {
            return Err(TeamAdminError::AlreadyInAnotherTeam);
        }

        let team = self.reads.team_with_members(team_id).await?;
        let owner_domain = MacroUserIdStr::parse_from_str(team.team.owner_id())
            .map(|owner| owner.email_part().domain_part().to_ascii_lowercase())
            .ok()
            .filter(|domain| !is_generic_email_domain(domain));
        let outside_domain =
            owner_domain.is_none_or(|domain| !email.domain_part().eq_ignore_ascii_case(&domain));
        Ok(InvitePlan::Send {
            email: email.email_str().to_owned(),
            outside_domain,
        })
    }
}

/// Refuse `kind` unless a person approved it.
fn require_approval(approval: Approval, kind: AccessChangeKind) -> Result<(), TeamAdminError> {
    match approval {
        Approval::ApprovedByPerson => Ok(()),
        Approval::Direct => Err(TeamAdminError::NeedsApproval(kind)),
    }
}

impl<R, W> TeamAdminService for TeamAdminServiceImpl<R, W>
where
    R: TeamAdminReads,
    W: TeamAdminWrites,
{
    #[tracing::instrument(skip(self, receipt, email), err)]
    async fn invite_member(
        &self,
        receipt: &EntityAccessReceipt<AdminTeamRole>,
        email: &str,
        approval: Approval,
    ) -> Result<InviteMemberOutcome, TeamAdminError> {
        let (team_id, actor) = Self::team_and_actor(receipt)?;
        let (email, outside_domain) = match self.plan_invite(&team_id, email).await? {
            InvitePlan::AlreadyMember => return Ok(InviteMemberOutcome::AlreadyMember),
            InvitePlan::Send {
                email,
                outside_domain,
            } => (email, outside_domain),
        };
        if outside_domain {
            require_approval(approval, AccessChangeKind::InviteOutsideDomain)?;
        }

        if self.writes.invite(actor, &email).await? {
            Ok(InviteMemberOutcome::Invited)
        } else {
            Ok(InviteMemberOutcome::AlreadyInvited)
        }
    }

    #[tracing::instrument(skip(self, receipt), err)]
    async fn set_member_role(
        &self,
        receipt: &EntityAccessReceipt<AdminTeamRole>,
        user_id: &MacroUserIdStr<'_>,
        role: AssignableTeamRole,
        approval: Approval,
    ) -> Result<(), TeamAdminError> {
        let (team_id, actor) = Self::team_and_actor(receipt)?;
        self.ensure_manageable_member(&team_id, user_id).await?;
        if role == AssignableTeamRole::Admin {
            require_approval(approval, AccessChangeKind::MakeAdmin)?;
        }
        self.writes.set_role(actor, user_id, role).await
    }

    #[tracing::instrument(skip(self, receipt), err)]
    async fn remove_member(
        &self,
        receipt: &EntityAccessReceipt<AdminTeamRole>,
        user_id: &MacroUserIdStr<'_>,
        approval: Approval,
    ) -> Result<(), TeamAdminError> {
        let (team_id, actor) = Self::team_and_actor(receipt)?;
        self.ensure_manageable_member(&team_id, user_id).await?;
        require_approval(approval, AccessChangeKind::RemoveMember)?;
        self.writes.remove(actor, user_id).await
    }

    #[tracing::instrument(skip(self, receipt), err)]
    async fn update_settings(
        &self,
        receipt: &EntityAccessReceipt<AdminTeamRole>,
        update: TeamSettingsUpdate,
        approval: Approval,
    ) -> Result<TeamSettings, TeamAdminError> {
        let (team_id, actor) = Self::team_and_actor(receipt)?;
        let name = match update.name.as_deref().map(str::trim) {
            Some("") => return Err(TeamAdminError::BlankTeamName),
            name => name,
        };

        let team = self.reads.team_with_members(&team_id).await?;
        let mut auto_join_domain = team.team.auto_join_domain().map(str::to_owned);
        // The route toggles, so only call it when the setting must change;
        // asking for the current state twice changes nothing.
        let toggle = update
            .auto_join_domain
            .is_some_and(|enabled| enabled != auto_join_domain.is_some());
        // Refuse before any write, so a refused change applies nothing.
        if toggle && auto_join_domain.is_none() {
            require_approval(approval, AccessChangeKind::TurnOnAutoJoin)?;
        }

        if let Some(name) = name {
            self.writes.rename(actor, name).await?;
        }
        if toggle {
            auto_join_domain = self.writes.toggle_auto_join_domain(actor).await?;
        }

        Ok(TeamSettings {
            name: name.unwrap_or(team.team.name()).to_owned(),
            auto_join_domain,
        })
    }

    #[tracing::instrument(skip(self, receipt, change), err)]
    async fn check_access_change(
        &self,
        receipt: &EntityAccessReceipt<AdminTeamRole>,
        change: &AccessChange,
    ) -> Result<(), TeamAdminError> {
        let (team_id, _) = Self::team_and_actor(receipt)?;
        match change {
            AccessChange::InviteOutsideDomain { email } => {
                self.plan_invite(&team_id, email).await.map(|_| ())
            }
            AccessChange::MakeAdmin { user_id } | AccessChange::RemoveMember { user_id } => {
                self.ensure_manageable_member(&team_id, user_id).await
            }
            AccessChange::TurnOnAutoJoin => Ok(()),
        }
    }
}

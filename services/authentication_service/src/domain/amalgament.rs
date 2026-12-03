//! Map a current platform member to an existing Macro team member.
//!
//! Assertions authenticate a platform identity. Only the browser launch
//! provisions anything, and only for a member with no link yet
//! ([`first_arrival`]); no assertion grants access to any other Macro resource.

pub mod agent_actions;
pub mod credits;
pub mod first_arrival;
pub mod support_access;
#[cfg(test)]
mod test;

use first_arrival::{FirstArrivals, VerifiedEmail};
use macro_auth::amalgament::{PlatformOrgId, PlatformRole, PlatformUserId};
use macro_user_id::user_id::MacroUserIdStr;
use thiserror::Error;
use uuid::Uuid;

/// A platform identity whose assertion was consumed and whose membership and
/// epoch were checked against the platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentPlatformMember {
    pub user_id: PlatformUserId,
    pub org_id: PlatformOrgId,
    pub role: PlatformRole,
    /// The address the platform has verified for this person. The platform
    /// reports it only to a caller holding the bridge key, and never for an
    /// unverified or disabled account.
    pub email: Option<VerifiedEmail>,
    /// The organization's display name, reported under the same conditions.
    pub org_name: Option<String>,
}

/// An existing Macro user and team with a live team membership.
#[derive(Debug, Clone)]
pub struct LinkedTeamMember {
    pub macro_user_id: MacroUserIdStr<'static>,
    pub team_id: Uuid,
    pub team_name: String,
    pub role: PlatformRole,
}

/// Refusals do not reveal whether a platform or Macro identity exists, with
/// one exception: a first arrival learns that a Macro account already holds
/// the address the platform verified for that same person.
#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
pub enum BridgeError {
    #[error("the assertion is not authorized")]
    Unauthorized,
    #[error("the team is not available to this member")]
    NotFound,
    #[error("the identity bridge is unavailable")]
    Unavailable,
    /// First arrival needs the platform's verified address and it was absent.
    #[error("the platform reported no verified email for this member")]
    EmailUnverified,
    /// A Macro account already holds the address and is not linked to this
    /// platform member; see [`first_arrival::account_step`].
    #[error("a Macro account with this email exists and is not linked")]
    AccountExistsUnlinked,
    /// The Macro user is already on a team other than the organization's.
    #[error("the Macro user already belongs to another team")]
    MemberOfAnotherTeam,
}

/// How many times one launch provisions a first arrival before refusing it.
const PROVISION_ATTEMPTS: u32 = 3;

/// The wait before the first provisioning retry; it doubles before each later one.
const PROVISION_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(250);

/// Provisions a first arrival, retrying an unavailable step within the same
/// launch. Provisioning is resumable, so a retry picks up an account the
/// failed attempt created. The launch therefore ends in the workspace instead
/// of an error page that only a reload (a second launch) gets past, as when
/// an invited member's first launch raced the identity provider's own
/// registration of the account. Refusals (unverified email, an unlinked
/// account, another team) are final and never retried. Only the final failure
/// is logged as an error.
async fn provision_until_settled<P: FirstArrivals>(
    arrivals: &P,
    member: &CurrentPlatformMember,
    retry_delay: std::time::Duration,
) -> Result<(), BridgeError> {
    let mut delay = retry_delay;
    for attempt in 1..=PROVISION_ATTEMPTS {
        match arrivals.provision(member).await {
            Ok(()) => {
                if attempt > 1 {
                    tracing::info!(attempt, "amalgament first arrival settled on retry");
                }
                return Ok(());
            }
            Err(BridgeError::Unavailable) if attempt < PROVISION_ATTEMPTS => {
                tracing::info!(attempt, "amalgament first arrival unavailable; retrying");
                tokio::time::sleep(delay).await;
                delay *= 2;
            }
            Err(BridgeError::Unavailable) => {
                tracing::error!(attempt, "amalgament first arrival failed");
                return Err(BridgeError::Unavailable);
            }
            Err(refusal) => return Err(refusal),
        }
    }
    Err(BridgeError::Unavailable)
}

/// Consumes a single-use assertion and checks live platform membership.
#[allow(async_fn_in_trait)] // Internal port; implementations are owned by this service.
pub trait PlatformMemberVerifier: Send + Sync {
    async fn verify_current(
        &self,
        assertion: &str,
        requested_org: Uuid,
    ) -> Result<Option<CurrentPlatformMember>, BridgeError>;

    /// The person's current role in the organization, asked without an
    /// assertion (a session's recheck). `None` when they are no longer a
    /// member, or the account is disabled.
    async fn current_role(
        &self,
        platform_user: PlatformUserId,
        platform_org: PlatformOrgId,
    ) -> Result<Option<PlatformRole>, BridgeError>;

    /// The same question for an MCP connection's refresh, naming its client.
    /// The platform then judges a support seat by that client's consent
    /// instead of the staff sign-in's age; a member's answer is unchanged.
    async fn current_role_for_mcp(
        &self,
        platform_user: PlatformUserId,
        platform_org: PlatformOrgId,
        _mcp_client: Uuid,
    ) -> Result<Option<PlatformRole>, BridgeError> {
        self.current_role(platform_user, platform_org).await
    }
}

/// Reads explicit identity links and live Macro team membership.
#[allow(async_fn_in_trait)] // Internal port; implementations are owned by this service.
pub trait TeamMemberLinks: Send + Sync {
    async fn linked_member(
        &self,
        platform_user: PlatformUserId,
        platform_org: PlatformOrgId,
    ) -> Result<Option<LinkedTeamMember>, BridgeError>;

    /// Whether this Macro user is a staff support seat. Its usage is never
    /// billed to the organization or counted against its allowances.
    async fn is_support_seat(
        &self,
        macro_user: &MacroUserIdStr<'static>,
    ) -> Result<bool, BridgeError>;

    /// The platform identity a Macro user is linked to, if any. A Macro user
    /// with no link is not governed by the bridge.
    async fn platform_identity_of(
        &self,
        macro_user: &MacroUserIdStr<'static>,
    ) -> Result<Option<(PlatformUserId, PlatformOrgId)>, BridgeError>;

    /// Historical user link for arming a hold already made before membership changed.
    async fn platform_user_of(
        &self,
        macro_user: &MacroUserIdStr<'static>,
    ) -> Result<Option<PlatformUserId>, BridgeError>;

    /// The organization's counted usage the platform has not charged yet.
    async fn pending_usage(
        &self,
        platform_org: PlatformOrgId,
    ) -> Result<credits::PendingUsage, BridgeError>;

    /// Listed staff's own cost on `day`, in micro-dollars: AI usage of every
    /// account linked to this platform user (their own and their seats),
    /// outside actions counted at our cost, and settled prepaid AI (held
    /// prepaid AI is not cost yet; the atomic takers count it against the
    /// cap). Fails closed unless implemented.
    async fn staff_cost_today(
        &self,
        _platform_user: PlatformUserId,
        _day: chrono::NaiveDate,
    ) -> Result<i64, BridgeError> {
        Err(BridgeError::Unavailable)
    }

    /// Add `micros` of outside-action cost for listed staff on `day` only
    /// when their cost that day (as [`Self::staff_cost_today`], plus held
    /// prepaid AI) stays within `cap_micros` with it, as one atomic
    /// admission: concurrent calls can never together pass the cap. True
    /// when it was added. Fails closed unless implemented.
    async fn take_staff_outside_cost(
        &self,
        _platform_user: PlatformUserId,
        _day: chrono::NaiveDate,
        _micros: i64,
        _cap_micros: i64,
    ) -> Result<bool, BridgeError> {
        Err(BridgeError::Unavailable)
    }

    /// Mark that the operator was told about `day`; true only the first
    /// time, so the alert goes out once.
    async fn mark_staff_alerted(
        &self,
        _platform_user: PlatformUserId,
        _day: chrono::NaiveDate,
    ) -> Result<bool, BridgeError> {
        Err(BridgeError::Unavailable)
    }

    /// Undo [`Self::mark_staff_alerted`] for `day` after the alert could not
    /// be sent, so a later check tries again.
    async fn clear_staff_alerted(
        &self,
        _platform_user: PlatformUserId,
        _day: chrono::NaiveDate,
    ) -> Result<(), BridgeError> {
        Err(BridgeError::Unavailable)
    }
}

/// Ordinary Macro document authorization and the final scoped metadata read.
#[allow(async_fn_in_trait)] // Internal port; implementations are owned by this service.
pub trait TeamDocumentResources: Send + Sync {
    async fn can_view(
        &self,
        actor: &MacroUserIdStr<'static>,
        document: Uuid,
    ) -> Result<bool, BridgeError>;
    async fn team_document_name(
        &self,
        team: Uuid,
        document: Uuid,
    ) -> Result<Option<String>, BridgeError>;
}

/// A team-owned document the mapped actor may view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentSummary {
    pub id: Uuid,
    pub name: String,
}

/// The team view this bridge is allowed to return.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamSummary {
    pub id: Uuid,
    pub name: String,
}

/// See [`TeamBridge::workspace_identity`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkspaceIdentity {
    /// The platform organization linked to the user's team, if any.
    pub platform_org_id: Option<Uuid>,
    /// Whether the user is an Amalgament staff support seat.
    pub support_seat: bool,
}

/// Resolves an assertion to a specific Macro team without adding permissions.
pub struct TeamBridge<V, R> {
    verifier: V,
    links: R,
}

impl<V, R> TeamBridge<V, R>
where
    V: PlatformMemberVerifier,
    R: TeamMemberLinks,
{
    /// Construct the bridge from a platform verifier and a Macro link reader.
    pub fn new(verifier: V, links: R) -> Self {
        Self { verifier, links }
    }

    /// Whether a Macro user's platform membership is a support role now.
    /// A membership converted to support keeps its Macro user and link, so
    /// only the platform knows; routines never run as one (review,
    /// 2026-11-13). A user with no link, or no longer on a linked team or
    /// in the organization, is not.
    pub async fn support_role_check(
        &self,
        macro_user: &MacroUserIdStr<'static>,
    ) -> Result<bool, BridgeError> {
        let (platform_user, platform_org) = match self.links.platform_identity_of(macro_user).await
        {
            Ok(Some(identity)) => identity,
            Ok(None) | Err(BridgeError::NotFound) => return Ok(false),
            Err(error) => return Err(error),
        };
        match self
            .verifier
            .current_role(platform_user, platform_org)
            .await
        {
            Ok(role) => Ok(role == Some(PlatformRole::Support)),
            Err(BridgeError::NotFound) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// The platform verifier this bridge uses.
    /// The platform user and organization a Macro user is linked to, if any.
    pub async fn platform_identity(
        &self,
        macro_user: &MacroUserIdStr<'static>,
    ) -> Result<Option<(PlatformUserId, PlatformOrgId)>, BridgeError> {
        self.links.platform_identity_of(macro_user).await
    }

    pub fn verifier(&self) -> &V {
        &self.verifier
    }

    /// What the workspace web app shows about a signed-in Macro user's
    /// platform link: the organization of their linked team (to mark the
    /// current business in the switcher) and whether the account is an
    /// Amalgament staff support seat (for the support banner). Display only:
    /// it grants nothing and no access decision reads it.
    pub async fn workspace_identity(
        &self,
        macro_user: &MacroUserIdStr<'static>,
    ) -> Result<WorkspaceIdentity, BridgeError> {
        let support_seat = self.links.is_support_seat(macro_user).await?;
        let platform_org_id = match self.links.platform_identity_of(macro_user).await {
            Ok(found) => found.map(|(_, org)| org.as_uuid()),
            // Linked, but not on a linked team: there is no current business.
            Err(BridgeError::NotFound) => None,
            Err(err) => return Err(err),
        };
        Ok(WorkspaceIdentity {
            platform_org_id,
            support_seat,
        })
    }

    /// Return an existing team only when the platform member is currently
    /// authorized and the linked Macro user is still a member in the same role.
    pub async fn resolve_team(
        &self,
        assertion: &str,
        platform_org: Uuid,
        requested_team: Uuid,
    ) -> Result<TeamSummary, BridgeError> {
        let linked = self
            .resolve_actor(assertion, platform_org, requested_team)
            .await?;
        Ok(TeamSummary {
            id: linked.team_id,
            name: linked.team_name,
        })
    }

    /// Return the existing Macro actor, after binding both organizations to
    /// the named team. Resource routes must still check `entity_access`.
    pub async fn resolve_actor(
        &self,
        assertion: &str,
        platform_org: Uuid,
        requested_team: Uuid,
    ) -> Result<LinkedTeamMember, BridgeError> {
        let current = self
            .verifier
            .verify_current(assertion, platform_org)
            .await?
            .ok_or(BridgeError::Unauthorized)?;
        if current.org_id.as_uuid() != platform_org {
            return Err(BridgeError::Unauthorized);
        }
        let linked = self
            .links
            .linked_member(current.user_id, current.org_id)
            .await?
            .ok_or(BridgeError::NotFound)?;
        if linked.team_id != requested_team || linked.role != current.role {
            return Err(BridgeError::NotFound);
        }
        Ok(linked)
    }

    /// Resolve an assertion to the linked Macro actor for a browser session.
    /// The team is the one the organization is linked to; the caller does not
    /// choose it. A member the bridge has never seen is provisioned first
    /// (see [`first_arrival`]); a member who is already linked is not.
    pub async fn resolve_session_actor<P: FirstArrivals>(
        &self,
        assertion: &str,
        platform_org: Uuid,
        arrivals: &P,
    ) -> Result<(CurrentPlatformMember, LinkedTeamMember), BridgeError> {
        let current = self
            .verifier
            .verify_current(assertion, platform_org)
            .await?
            .ok_or(BridgeError::Unauthorized)?;
        if current.org_id.as_uuid() != platform_org {
            return Err(BridgeError::Unauthorized);
        }
        let linked = match self
            .links
            .linked_member(current.user_id, current.org_id)
            .await?
        {
            Some(linked) => linked,
            None => {
                // A no-op when the member is linked but not on the
                // organization's team; that stays a refusal below.
                provision_until_settled(arrivals, &current, PROVISION_RETRY_DELAY).await?;
                self.links
                    .linked_member(current.user_id, current.org_id)
                    .await?
                    .ok_or(BridgeError::NotFound)?
            }
        };
        if linked.role != current.role {
            return Err(BridgeError::NotFound);
        }
        Ok((current, linked))
    }

    /// Whether a Macro session may continue. A user with no platform link is
    /// outside the bridge and always continues; a linked user continues only
    /// while the platform still reports the same membership and role and the
    /// Macro team membership still matches.
    pub async fn session_still_current(
        &self,
        macro_user: &MacroUserIdStr<'static>,
    ) -> Result<bool, BridgeError> {
        self.session_still_current_for(macro_user, None).await
    }

    /// `session_still_current` for an MCP refresh, when the grant names its
    /// client: the platform judges a support seat by that client's consent.
    pub async fn session_still_current_for(
        &self,
        macro_user: &MacroUserIdStr<'static>,
        mcp_client: Option<Uuid>,
    ) -> Result<bool, BridgeError> {
        let (platform_user, platform_org) = match self.links.platform_identity_of(macro_user).await
        {
            Ok(Some(identity)) => identity,
            Ok(None) => return Ok(true),
            // Linked to the platform but no longer on a linked team.
            Err(BridgeError::NotFound) => return Ok(false),
            Err(error) => return Err(error),
        };
        let role = match mcp_client {
            Some(client) => {
                self.verifier
                    .current_role_for_mcp(platform_user, platform_org, client)
                    .await?
            }
            None => {
                self.verifier
                    .current_role(platform_user, platform_org)
                    .await?
            }
        };
        let Some(role) = role else {
            return Ok(false);
        };
        let Some(linked) = self
            .links
            .linked_member(platform_user, platform_org)
            .await?
        else {
            return Ok(false);
        };
        Ok(linked.role == role
            && linked
                .macro_user_id
                .as_ref()
                .eq_ignore_ascii_case(macro_user.as_ref()))
    }

    /// Check existing Macro entity permissions, then make the team-scoped
    /// metadata query last so ownership changes cannot expose stale metadata.
    pub async fn resolve_document<D: TeamDocumentResources>(
        &self,
        assertion: &str,
        platform_org: Uuid,
        requested_team: Uuid,
        document: Uuid,
        resources: &D,
    ) -> Result<DocumentSummary, BridgeError> {
        let linked = self
            .resolve_actor(assertion, platform_org, requested_team)
            .await?;
        if !resources.can_view(&linked.macro_user_id, document).await? {
            return Err(BridgeError::NotFound);
        }
        let name = resources
            .team_document_name(requested_team, document)
            .await?
            .ok_or(BridgeError::NotFound)?;
        Ok(DocumentSummary { id: document, name })
    }
}

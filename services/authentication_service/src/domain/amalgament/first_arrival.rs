//! First arrival: a verified platform member with no Macro link yet gets a
//! Macro account, a place on the organization's Macro team and the links.
//!
//! The decisions are pure functions here; the adapter runs them inside one
//! database transaction that holds an advisory lock on the organization and
//! the platform user, so two launches at once (two tabs, two colleagues)
//! cannot create two accounts, two teams or two links.

#[cfg(test)]
mod test;

use std::fmt;

use macro_auth::amalgament::{PlatformOrgId, PlatformRole, PlatformUserId};
use macro_user_id::{email::Email, user_id::MacroUserIdStr};
use uuid::Uuid;

use super::{BridgeError, CurrentPlatformMember};

/// Team name used when the platform reports no organization name.
pub const DEFAULT_TEAM_NAME: &str = "Workspace";
/// Macro refuses team names longer than this many bytes.
const MAX_TEAM_NAME_BYTES: usize = 50;

/// An address the platform has verified. `Debug` never prints it.
#[derive(Clone, PartialEq, Eq)]
pub struct VerifiedEmail(String);

impl VerifiedEmail {
    /// Accept an address Macro can use as a user email, lowercased.
    pub fn parse(value: &str) -> Option<Self> {
        let email = Email::parse_from_str(value.trim()).ok()?.lowercase();
        Some(Self(email.as_ref().to_owned()))
    }

    /// The lowercased address.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for VerifiedEmail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("VerifiedEmail(<redacted>)")
    }
}

/// The name a newly created team gets: the organization's name, trimmed and
/// cut to Macro's limit, or [`DEFAULT_TEAM_NAME`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamName(String);

impl TeamName {
    /// Derive the team name from the platform's organization name.
    pub fn from_org_name(org_name: Option<&str>) -> Self {
        let trimmed = org_name.map(str::trim).unwrap_or_default();
        let mut end = trimmed.len().min(MAX_TEAM_NAME_BYTES);
        while !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        let name = trimmed[..end].trim_end();
        if name.is_empty() {
            Self(DEFAULT_TEAM_NAME.to_owned())
        } else {
            Self(name.to_owned())
        }
    }

    /// The team name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A Macro account that already holds the arriving member's address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingAccount {
    /// The Macro user profile id (`"User".id`), when the profile exists.
    pub macro_user_id: Option<MacroUserIdStr<'static>>,
    /// The identity-provider user id (`macro_user.id`), when it exists.
    pub fusionauth_user_id: Option<Uuid>,
}

/// What to do about the Macro account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountStep {
    /// No account holds the address: create one.
    Create,
    /// The bridge created this account on an earlier launch that stopped
    /// before linking it; finish that launch.
    Resume(MacroUserIdStr<'static>),
}

/// The identity-provider id the bridge gives an account it creates for a
/// platform user. Deterministic, so a launch that stopped halfway can tell
/// its own account from someone else's.
pub fn provisioned_account_id(platform_user: PlatformUserId) -> Uuid {
    platform_user.as_uuid()
}

/// The identity-provider id the bridge gives a staff support seat: one per
/// (staff platform user, organization), deterministic so a stopped launch
/// resumes its own seat. Never the staff person's own account id.
pub fn seat_account_id(platform_user: PlatformUserId, platform_org: PlatformOrgId) -> Uuid {
    const NAMESPACE: Uuid = Uuid::from_u128(0x6a1e_5ea7_0000_4000_8000_a3a1_9a3e_0001);
    let mut name = [0u8; 32];
    name[..16].copy_from_slice(platform_user.as_uuid().as_bytes());
    name[16..].copy_from_slice(platform_org.as_uuid().as_bytes());
    Uuid::new_v5(&NAMESPACE, &name)
}

/// What to do about a support seat's team: join the organization's team, or
/// create it when the organization has none yet (an organization Amalgament
/// set up before its client arrived). A seat that creates the team holds the
/// row's owner only until the organization's first platform owner arrives
/// and takes it ([`takes_team_ownership`]); its role stays admin throughout.
/// A seat never moves off another team.
pub fn seat_team_step(
    organization_team: Option<Uuid>,
    current_team: Option<Uuid>,
) -> Result<TeamStep, BridgeError> {
    match (organization_team, current_team) {
        (Some(team), Some(current)) if team == current => Ok(TeamStep::AlreadyMember(team)),
        (_, Some(_)) => Err(BridgeError::MemberOfAnotherTeam),
        (Some(team), None) => Ok(TeamStep::Join(team)),
        (None, None) => Ok(TeamStep::Create),
    }
}

/// Whether a platform owner's first arrival takes the team's owner row.
/// The platform decides who owns the organization; the Macro row Macro
/// needs an owner for follows it. It moves to the arriving owner when it is
/// held by anyone else: a support seat that created the team, or an account
/// whose owner left the organization (its client accepted ownership later).
pub fn takes_team_ownership(role: PlatformRole, team_owner_is_arriving_user: bool) -> bool {
    role == PlatformRole::Owner && !team_owner_is_arriving_user
}

/// Decide whether the member's address may get a Macro account.
///
/// An existing Macro account with that address is never linked here, even
/// though the platform verified the address. Linking would hand that
/// account, with its documents, team and grants, to whoever controls the
/// address on the platform today: a reassigned work address, an address
/// verified under weaker rules than Macro's, or a platform account opened by
/// someone else. That is an account takeover, so the owner must link the
/// accounts deliberately instead. The only account accepted is the one the
/// bridge itself created for this platform user (its identity-provider id is
/// [`provisioned_account_id`]).
pub fn account_step(
    platform_user: PlatformUserId,
    existing: Option<ExistingAccount>,
) -> Result<AccountStep, BridgeError> {
    account_step_for(provisioned_account_id(platform_user), existing)
}

/// [`account_step`] for an account the bridge creates under `expected_id`
/// (a member's platform user id, or a support seat's [`seat_account_id`]).
pub fn account_step_for(
    expected_id: Uuid,
    existing: Option<ExistingAccount>,
) -> Result<AccountStep, BridgeError> {
    let Some(existing) = existing else {
        return Ok(AccountStep::Create);
    };
    match existing {
        ExistingAccount {
            macro_user_id: Some(macro_user_id),
            fusionauth_user_id: Some(fusionauth_user_id),
        } if fusionauth_user_id == expected_id => Ok(AccountStep::Resume(macro_user_id)),
        _ => Err(BridgeError::AccountExistsUnlinked),
    }
}

/// What to do about the Macro team.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TeamStep {
    /// Add the user to the organization's team.
    Join(Uuid),
    /// The user is already on the organization's team.
    AlreadyMember(Uuid),
    /// The organization has no team yet: create it with this user as owner.
    Create,
}

/// Decide the team, given the organization's linked team and the team the
/// user is on now. MacroDB allows one team per user
/// (`team_user_user_id_unique`), so a user on any other team is refused
/// rather than moved.
pub fn team_step(
    organization_team: Option<Uuid>,
    current_team: Option<Uuid>,
) -> Result<TeamStep, BridgeError> {
    match (organization_team, current_team) {
        (Some(team), Some(current)) if team == current => Ok(TeamStep::AlreadyMember(team)),
        (_, Some(_)) => Err(BridgeError::MemberOfAnotherTeam),
        (Some(team), None) => Ok(TeamStep::Join(team)),
        (None, None) => Ok(TeamStep::Create),
    }
}

/// The verified address first arrival requires. Absent means refuse: the
/// bridge never guesses an address.
pub fn required_email(member: &CurrentPlatformMember) -> Result<&VerifiedEmail, BridgeError> {
    member.email.as_ref().ok_or(BridgeError::EmailUnverified)
}

/// Outcome of asking the identity provider for an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountCreation {
    /// The account was created (or already existed with the requested id).
    Created,
    /// The identity provider already has a user with this address.
    EmailTaken,
}

/// Creates the identity-provider user, which in turn runs Macro's ordinary
/// user-creation webhook (the Macro user and profile rows, team auto-join).
#[expect(
    async_fn_in_trait,
    reason = "internal port; implementations are owned by this service"
)]
pub trait MacroAccounts: Send + Sync {
    /// Create a verified, passwordless user with the given id and address,
    /// registered with the Macro application.
    async fn create_account(
        &self,
        fusionauth_user_id: Uuid,
        email: &VerifiedEmail,
    ) -> Result<AccountCreation, BridgeError>;
}

/// Provisions a member who has no link. Linked members are left unchanged.
#[expect(
    async_fn_in_trait,
    reason = "internal port; implementations are owned by this service"
)]
pub trait FirstArrivals: Send + Sync {
    /// Create whatever is missing for this member, atomically with the
    /// links, or refuse. Safe to repeat and to run concurrently.
    async fn provision(&self, member: &CurrentPlatformMember) -> Result<(), BridgeError>;
}

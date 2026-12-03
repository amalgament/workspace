//! First-arrival provisioning in MacroDB, and the FusionAuth account it needs.
//!
//! One transaction holds advisory locks on the organization and the platform
//! user from the first read to the commit. A second launch for either waits,
//! then finds the link the first one committed. The FusionAuth user is the
//! only effect outside the transaction; its id is derived from the platform
//! user ([`provisioned_account_id`]), so a launch that stops after creating
//! it is resumed by the next one instead of refused.
//!
//! The team rows are written here rather than through `teams::TeamService`
//! because they must commit atomically with `amalgament_team_link` under the
//! organization lock; a team created on its own connection and then left
//! unlinked by a failure would block that organization for good. The writes
//! mirror the teams repository's free-team creation and direct join (team,
//! owner membership, CRM settings row, seat count, pending invite cleanup),
//! except that an Amalgament team's CRM starts on.
//! They do not create the team channel or publish `macro.teams` events.

#[cfg(test)]
mod test;

use std::{
    net::{IpAddr, Ipv4Addr},
    sync::Arc,
};

use fusionauth::{FusionAuthClient, error::FusionAuthClientError};
use macro_auth::amalgament::PlatformRole;
use macro_user_id::{cowlike::CowLike, user_id::MacroUserIdStr};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    domain::amalgament::{
        BridgeError, CurrentPlatformMember,
        first_arrival::{
            AccountCreation, AccountStep, ExistingAccount, FirstArrivals, MacroAccounts, TeamName,
            TeamStep, VerifiedEmail, account_step, account_step_for, provisioned_account_id,
            required_email, seat_account_id, seat_team_step, takes_team_ownership, team_step,
        },
    },
    generate_password::generate_random_password,
};

/// How long a launch waits for a concurrent launch of the same organization
/// or user before giving up with 503.
const LOCK_TIMEOUT: &str = "15s";

/// The Macro team role that mirrors a platform role. The session check
/// (`linked_member`) requires the two to match.
fn team_role(role: PlatformRole) -> &'static str {
    match role {
        PlatformRole::Owner => "owner",
        PlatformRole::Admin => "admin",
        PlatformRole::Member => "member",
        // A support seat is a workspace admin, never an owner.
        PlatformRole::Support => "admin",
    }
}

fn unavailable(error: sqlx::Error) -> BridgeError {
    tracing::error!(error=?error, "amalgament first arrival: database error");
    BridgeError::Unavailable
}

/// Provisions unlinked members in MacroDB, creating accounts through `A`.
pub struct PgFirstArrivals<A> {
    pool: PgPool,
    accounts: A,
}

impl<A> PgFirstArrivals<A> {
    pub fn new(pool: PgPool, accounts: A) -> Self {
        Self { pool, accounts }
    }
}

impl<A: MacroAccounts> FirstArrivals for PgFirstArrivals<A> {
    #[tracing::instrument(
        name = "amalgament.first_arrival",
        skip_all,
        fields(
            platform_user_id = %member.user_id.as_uuid(),
            platform_org_id = %member.org_id.as_uuid(),
            account = tracing::field::Empty,
            team = tracing::field::Empty,
            team_id = tracing::field::Empty,
        ),
        // One attempt; the launch retries an unavailable one and logs the
        // final failure as an error (`provision_until_settled`).
        err(level = tracing::Level::WARN)
    )]
    async fn provision(&self, member: &CurrentPlatformMember) -> Result<(), BridgeError> {
        if member.role == PlatformRole::Support {
            return self.provision_seat(member).await;
        }
        let platform_user = member.user_id.as_uuid();
        let platform_org = member.org_id.as_uuid();
        let mut tx = self.pool.begin().await.map_err(unavailable)?;
        lock(&mut tx, platform_org, platform_user).await?;

        // Linked already: by a concurrent launch that just committed, or a
        // member who is linked but not on the team. Either way, nothing here.
        let linked = sqlx::query_scalar!(
            "SELECT macro_user_id FROM amalgament_user_link WHERE platform_user_id = $1",
            platform_user,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(unavailable)?;
        if linked.is_some() {
            return Ok(());
        }

        let email = required_email(member)?;
        let span = tracing::Span::current();
        let existing = existing_account(&mut tx, email).await?;
        let macro_user_id = match account_step(member.user_id, existing)? {
            AccountStep::Create => {
                span.record("account", "created");
                self.create_account(&mut tx, provisioned_account_id(member.user_id), email)
                    .await?
            }
            AccountStep::Resume(macro_user_id) => {
                span.record("account", "resumed");
                // The identity-provider half may be what failed last time.
                self.announce(provisioned_account_id(member.user_id), email)
                    .await?;
                self.accounts
                    .create_account(provisioned_account_id(member.user_id), email)
                    .await?;
                macro_user_id
            }
        };

        let organization_team = sqlx::query_scalar!(
            "SELECT macro_team_id FROM amalgament_team_link WHERE platform_org_id = $1",
            platform_org,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(unavailable)?;
        let current_team = sqlx::query_scalar!(
            "SELECT team_id FROM team_user WHERE user_id = $1",
            macro_user_id.as_ref(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(unavailable)?;
        let role = team_role(member.role);
        let team_id = match team_step(organization_team, current_team)? {
            TeamStep::Join(team_id) => {
                span.record("team", "joined");
                join_team(&mut tx, team_id, &macro_user_id, email, role, true).await?;
                team_id
            }
            TeamStep::AlreadyMember(team_id) => {
                span.record("team", "already_member");
                // Joined by another path (an email-domain auto-join) with
                // Macro's default role; the platform decides the role here.
                sqlx::query!(
                    "UPDATE team_user SET team_role = $3::text::team_role WHERE team_id = $1 AND user_id = $2",
                    team_id,
                    macro_user_id.as_ref(),
                    role,
                )
                .execute(&mut *tx)
                .await
                .map_err(unavailable)?;
                team_id
            }
            TeamStep::Create => {
                span.record("team", "created");
                let name = TeamName::from_org_name(member.org_name.as_deref());
                create_team(&mut tx, platform_org, &macro_user_id, &name, role, true).await?
            }
        };
        span.record("team_id", tracing::field::display(team_id));
        take_ownership_if_owner(&mut tx, team_id, &macro_user_id, member.role).await?;

        sqlx::query!(
            "INSERT INTO amalgament_user_link (platform_user_id, macro_user_id) VALUES ($1, $2)",
            platform_user,
            macro_user_id.as_ref(),
        )
        .execute(&mut *tx)
        .await
        .map_err(unavailable)?;
        tx.commit().await.map_err(unavailable)?;
        Ok(())
    }
}

impl<A: MacroAccounts> PgFirstArrivals<A> {
    /// A staff support seat: its own Macro account (the platform's seat
    /// address, an id derived from the staff user and the organization) on the
    /// organization's team as admin, recorded in `amalgament_staff_seat`.
    /// Never the staff person's own account. When the organization has no team
    /// yet, the seat creates it and holds its owner row only until the first
    /// platform owner arrives.
    #[tracing::instrument(name = "amalgament.first_arrival.seat", skip_all, fields(platform_org_id = %member.org_id.as_uuid()), err)]
    async fn provision_seat(&self, member: &CurrentPlatformMember) -> Result<(), BridgeError> {
        let platform_user = member.user_id.as_uuid();
        let platform_org = member.org_id.as_uuid();
        let mut tx = self.pool.begin().await.map_err(unavailable)?;
        lock(&mut tx, platform_org, platform_user).await?;
        let seated = sqlx::query_scalar!(
            r#"SELECT macro_user_id FROM amalgament_staff_seat WHERE platform_user_id = $1 AND platform_org_id = $2"#,
            platform_user,
            platform_org,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(unavailable)?;
        if seated.is_some() {
            return Ok(());
        }
        let organization_team = sqlx::query_scalar!(
            "SELECT macro_team_id FROM amalgament_team_link WHERE platform_org_id = $1",
            platform_org,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(unavailable)?;
        let email = required_email(member)?;
        let seat_id = seat_account_id(member.user_id, member.org_id);
        let existing = existing_account(&mut tx, email).await?;
        let macro_user_id = match account_step_for(seat_id, existing)? {
            AccountStep::Create => self.create_account(&mut tx, seat_id, email).await?,
            AccountStep::Resume(macro_user_id) => {
                // The identity-provider half may be what failed last time.
                self.announce(seat_id, email).await?;
                self.accounts.create_account(seat_id, email).await?;
                macro_user_id
            }
        };
        let current_team = sqlx::query_scalar!(
            "SELECT team_id FROM team_user WHERE user_id = $1",
            macro_user_id.as_ref(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(unavailable)?;
        let role = team_role(PlatformRole::Support);
        match seat_team_step(organization_team, current_team)? {
            TeamStep::Join(team_id) => {
                join_team(&mut tx, team_id, &macro_user_id, email, role, false).await?
            }
            TeamStep::AlreadyMember(team_id) => {
                sqlx::query!(
                    "UPDATE team_user SET team_role = $3::text::team_role WHERE team_id = $1 AND user_id = $2",
                    team_id,
                    macro_user_id.as_ref(),
                    role,
                )
                .execute(&mut *tx)
                .await
                .map_err(unavailable)?;
            }
            TeamStep::Create => {
                // An organization Amalgament set up before its client arrived:
                // the seat opens its workspace. Not a paid seat; the owner row
                // passes to the first platform owner who arrives.
                let name = TeamName::from_org_name(member.org_name.as_deref());
                create_team(&mut tx, platform_org, &macro_user_id, &name, role, false).await?;
            }
        }
        sqlx::query!(
            "INSERT INTO amalgament_staff_seat (platform_user_id, platform_org_id, macro_user_id) VALUES ($1, $2, $3)",
            platform_user,
            platform_org,
            macro_user_id.as_ref(),
        )
        .execute(&mut *tx)
        .await
        .map_err(unavailable)?;
        tx.commit().await.map_err(unavailable)?;
        Ok(())
    }

    /// Tell the create-user webhook this account is the bridge's, before
    /// FusionAuth is asked to create it.
    async fn announce(
        &self,
        fusionauth_user_id: Uuid,
        email: &VerifiedEmail,
    ) -> Result<(), BridgeError> {
        super::expected_account::announce(&self.pool, fusionauth_user_id, email.as_str())
            .await
            .map_err(unavailable)
    }

    /// Create the account and read back the profile Macro's create-user
    /// webhook wrote while FusionAuth created the user.
    async fn create_account(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        fusionauth_user_id: Uuid,
        email: &VerifiedEmail,
    ) -> Result<MacroUserIdStr<'static>, BridgeError> {
        self.announce(fusionauth_user_id, email).await?;
        match self
            .accounts
            .create_account(fusionauth_user_id, email)
            .await?
        {
            AccountCreation::Created => {}
            // An identity-provider user with this address but no Macro rows.
            AccountCreation::EmailTaken => return Err(BridgeError::AccountExistsUnlinked),
        }
        let profile = sqlx::query_scalar!(
            r#"SELECT id FROM "User" WHERE macro_user_id = $1"#,
            fusionauth_user_id,
        )
        .fetch_optional(&mut **tx)
        .await
        .map_err(unavailable)?;
        let Some(profile) = profile else {
            tracing::error!("amalgament first arrival: account created without a Macro profile");
            return Err(BridgeError::Unavailable);
        };
        MacroUserIdStr::parse_from_str(&profile)
            .map(CowLike::into_owned)
            .map_err(|_| BridgeError::Unavailable)
    }
}

/// Serialize launches for this organization and this platform user until
/// the transaction ends. Organization first, always, so two locks never
/// wait on each other in opposite orders.
async fn lock(
    tx: &mut Transaction<'_, Postgres>,
    platform_org: Uuid,
    platform_user: Uuid,
) -> Result<(), BridgeError> {
    sqlx::query_scalar!(
        r#"SELECT set_config('lock_timeout', $1, true) AS "set!""#,
        LOCK_TIMEOUT,
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(unavailable)?;
    // `pg_advisory_xact_lock` returns void, which SQLx cannot decode, so
    // the locks are taken in a subquery.
    sqlx::query_scalar!(
        r#"
        SELECT 1 AS "locked!"
        FROM (
            SELECT pg_advisory_xact_lock(hashtextextended('amalgament_org:' || $1::uuid::text, 0)),
                   pg_advisory_xact_lock(hashtextextended('amalgament_user:' || $2::uuid::text, 0))
        ) AS locks
        "#,
        platform_org,
        platform_user,
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(unavailable)?;
    Ok(())
}

/// A Macro account holding the address, in either user table.
async fn existing_account(
    tx: &mut Transaction<'_, Postgres>,
    email: &VerifiedEmail,
) -> Result<Option<ExistingAccount>, BridgeError> {
    let profile = sqlx::query!(
        r#"SELECT id, macro_user_id AS "macro_user_id?" FROM "User" WHERE email = $1"#,
        email.as_str(),
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(unavailable)?;
    let account = sqlx::query_scalar!("SELECT id FROM macro_user WHERE email = $1", email.as_str())
        .fetch_optional(&mut **tx)
        .await
        .map_err(unavailable)?;
    if profile.is_none() && account.is_none() {
        return Ok(None);
    }
    let macro_user_id = match &profile {
        Some(profile) => Some(
            MacroUserIdStr::parse_from_str(&profile.id)
                .map(CowLike::into_owned)
                .map_err(|_| BridgeError::Unavailable)?,
        ),
        None => None,
    };
    // The account behind the profile, else the one holding the address.
    let fusionauth_user_id = profile
        .and_then(|profile| profile.macro_user_id)
        .or(account);
    Ok(Some(ExistingAccount {
        macro_user_id,
        fusionauth_user_id,
    }))
}

/// Add the user to an existing team, as the teams repository's direct join
/// does, but in the caller's transaction and with the platform's role.
async fn join_team(
    tx: &mut Transaction<'_, Postgres>,
    team_id: Uuid,
    macro_user_id: &MacroUserIdStr<'static>,
    email: &VerifiedEmail,
    role: &str,
    paid_seat: bool,
) -> Result<(), BridgeError> {
    sqlx::query!(
        "INSERT INTO team_user (team_id, user_id, team_role) VALUES ($1, $2, $3::text::team_role)",
        team_id,
        macro_user_id.as_ref(),
        role,
    )
    .execute(&mut **tx)
    .await
    .map_err(membership_error)?;
    sqlx::query!(
        "DELETE FROM team_invite WHERE team_id = $1 AND email = $2",
        team_id,
        email.as_str(),
    )
    .execute(&mut **tx)
    .await
    .map_err(unavailable)?;
    // A support seat never costs the client a seat.
    if paid_seat {
        sqlx::query!(
            "UPDATE team SET seat_count = seat_count + 1 WHERE id = $1",
            team_id
        )
        .execute(&mut **tx)
        .await
        .map_err(unavailable)?;
    }
    Ok(())
}

/// Create the organization's free team with this user as owner, and link it.
/// `paid_seat` is false for a support seat, which never costs the client one.
async fn create_team(
    tx: &mut Transaction<'_, Postgres>,
    platform_org: Uuid,
    macro_user_id: &MacroUserIdStr<'static>,
    name: &TeamName,
    role: &str,
    paid_seat: bool,
) -> Result<Uuid, BridgeError> {
    let team_id = macro_uuid::generate_uuid_v7();
    sqlx::query!(
        r#"
        INSERT INTO team (id, name, slug, owner_id, seat_count, subscription_id, paying)
        VALUES ($1, $2, $3, $4, $5, NULL, FALSE)
        "#,
        team_id,
        name.as_str(),
        teams::domain::model::team_slug_from_name(name.as_str()),
        macro_user_id.as_ref(),
        i32::from(paid_seat),
    )
    .execute(&mut **tx)
    .await
    .map_err(unavailable)?;
    // The membership role mirrors the platform role even for the team's
    // owner, so a platform member who arrives first owns the row Macro needs
    // an owner for, without gaining owner rights over colleagues.
    sqlx::query!(
        "INSERT INTO team_user (team_id, user_id, team_role) VALUES ($1, $2, $3::text::team_role)",
        team_id,
        macro_user_id.as_ref(),
        role,
    )
    .execute(&mut **tx)
    .await
    .map_err(membership_error)?;
    // CRM starts on for every Amalgament workspace (owner decision,
    // 2026-11-13); upstream teams keep the column's default, off.
    sqlx::query!(
        "INSERT INTO team_crm_settings (team_id, crm_enabled) VALUES ($1, TRUE)",
        team_id
    )
    .execute(&mut **tx)
    .await
    .map_err(unavailable)?;
    sqlx::query!(
        "INSERT INTO amalgament_team_link (platform_org_id, macro_team_id) VALUES ($1, $2)",
        platform_org,
        team_id,
    )
    .execute(&mut **tx)
    .await
    .map_err(unavailable)?;
    Ok(team_id)
}

/// A platform owner's first arrival takes the team's owner row from whoever
/// holds it ([`takes_team_ownership`]), in the provisioning transaction.
async fn take_ownership_if_owner(
    tx: &mut Transaction<'_, Postgres>,
    team_id: Uuid,
    macro_user_id: &MacroUserIdStr<'static>,
    role: PlatformRole,
) -> Result<(), BridgeError> {
    let owner = sqlx::query_scalar!(
        "SELECT owner_id FROM team WHERE id = $1 FOR UPDATE",
        team_id
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(unavailable)?;
    if !takes_team_ownership(role, owner == macro_user_id.as_ref()) {
        return Ok(());
    }
    sqlx::query!(
        "UPDATE team SET owner_id = $2 WHERE id = $1",
        team_id,
        macro_user_id.as_ref(),
    )
    .execute(&mut **tx)
    .await
    .map_err(unavailable)?;
    tracing::info!(team_id = %team_id, "amalgament first arrival: team owner row moved to the platform owner");
    Ok(())
}

/// A membership insert that hit `team_user_user_id_unique` lost a race with
/// another join (an email-domain auto-join running in the create-user
/// webhook): the user is on another team now.
fn membership_error(error: sqlx::Error) -> BridgeError {
    match &error {
        sqlx::Error::Database(db) if db.constraint() == Some("team_user_user_id_unique") => {
            BridgeError::MemberOfAnotherTeam
        }
        _ => unavailable(error),
    }
}

/// Creates bridge accounts through FusionAuth's admin API. Creating the user
/// runs the `user.create` webhook, which writes the Macro user and profile
/// and starts the usual follow-ups (team auto-join, experiments).
pub struct FusionAuthMacroAccounts {
    client: Arc<FusionAuthClient>,
}

impl FusionAuthMacroAccounts {
    pub fn new(client: Arc<FusionAuthClient>) -> Self {
        Self { client }
    }
}

impl MacroAccounts for FusionAuthMacroAccounts {
    // WARN: a failed creation is retried by the launch, which logs the final
    // failure as an error.
    #[tracing::instrument(name = "amalgament.create_account", skip_all, fields(fusionauth_user_id = %fusionauth_user_id), err(level = tracing::Level::WARN))]
    async fn create_account(
        &self,
        fusionauth_user_id: Uuid,
        email: &VerifiedEmail,
    ) -> Result<AccountCreation, BridgeError> {
        let id = fusionauth_user_id.to_string();
        let user = fusionauth::user::create::User {
            email: email.as_str().into(),
            // FusionAuth requires one; nobody ever learns it. Sign-in is the
            // bridge's server-side passwordless pair.
            password: generate_random_password().into(),
            username: None,
            // No signup metadata: a bridged account is never an agent signup.
            data: None,
        };
        // The launch is a server-to-server call, so no browser address is
        // known; every first arrival shares the create-user webhook's
        // per-address hourly limit.
        let creation = match self
            .client
            .create_user_with_id(&id, user, true, IpAddr::V4(Ipv4Addr::LOCALHOST))
            .await
        {
            Ok(_) => AccountCreation::Created,
            // A duplicate address, or the id from an earlier attempt.
            Err(FusionAuthClientError::UserAlreadyExists) => AccountCreation::EmailTaken,
            Err(_) => {
                // The error can carry FusionAuth's response body, which may
                // echo the address; record only that it failed.
                tracing::warn!("amalgament first arrival: FusionAuth user creation failed");
                return Err(BridgeError::Unavailable);
            }
        };
        // The `user.create.complete` webhook registers new users too, but
        // asynchronously; register now so the passwordless sign-in that
        // follows never races it.
        register_until_settled(creation, REGISTRATION_RETRY_DELAY, || {
            self.client.register_user(&id)
        })
        .await
    }
}

/// How many times a first arrival asks FusionAuth to register its account.
const REGISTRATION_ATTEMPTS: u32 = 3;

/// The wait before the first retry; it doubles before each later one.
const REGISTRATION_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(200);

/// Registers the account, retrying a failure that may be the race with the
/// `user.create.complete` webhook registering the same user at the same
/// moment. The retry then finds the registration (`[duplicate]`) and
/// succeeds. A retry that settles is an INFO line; registration that still
/// fails is a WARN, and the launch, which provisions again, logs the final
/// failure as an error.
async fn register_until_settled<F, Fut>(
    creation: AccountCreation,
    retry_delay: std::time::Duration,
    mut register: F,
) -> Result<AccountCreation, BridgeError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<(), FusionAuthClientError>>,
{
    let mut delay = retry_delay;
    for attempt in 1..=REGISTRATION_ATTEMPTS {
        match register().await {
            Ok(()) | Err(FusionAuthClientError::UserAlreadyRegistered) => {
                if attempt > 1 {
                    tracing::info!(
                        attempt,
                        "amalgament first arrival: FusionAuth registration settled on retry"
                    );
                }
                return Ok(creation);
            }
            // The email belongs to someone else's FusionAuth user, not this id.
            Err(FusionAuthClientError::UserDoesNotExist)
                if creation == AccountCreation::EmailTaken =>
            {
                return Ok(creation);
            }
            // The error can carry FusionAuth's response body; record only
            // its kind.
            Err(error) if attempt < REGISTRATION_ATTEMPTS => {
                tracing::info!(
                    attempt,
                    failure = %error,
                    "amalgament first arrival: FusionAuth registration did not settle; retrying"
                );
                tokio::time::sleep(delay).await;
                delay *= 2;
            }
            Err(error) => {
                tracing::warn!(
                    attempt,
                    failure = %error,
                    "amalgament first arrival: FusionAuth registration failed"
                );
                return Err(BridgeError::Unavailable);
            }
        }
    }
    Err(BridgeError::Unavailable)
}

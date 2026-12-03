use std::collections::HashMap;
use std::sync::Mutex;

use chrono::{TimeZone, Utc};
use macro_user_id::cowlike::CowLike;

use super::*;
use crate::domain::models::ShareUseCounts;

const OWNER: &str = "macro|owner@example.com";
const MEMBER: &str = "macro|member@example.com";
const OUTSIDER: &str = "macro|outsider@example.com";
const STAFF: &str = "macro|staff@example.com";
const GITHUB: &str = "github";
const READ_TOOL: &str = "GITHUB_LIST_REPOSITORIES";
const WRITE_TOOL: &str = "GITHUB_CREATE_AN_ISSUE";
const UNKNOWN_TOOL: &str = "GITHUB_SOMETHING_NEW";

fn user(id: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str(id).unwrap().into_owned()
}

fn team() -> Uuid {
    Uuid::from_u128(1)
}

fn other_team() -> Uuid {
    Uuid::from_u128(2)
}

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 13, 12, 0, 0).unwrap()
}

/// Connections, memberships and grants in memory, keeping the store's
/// rules only (one live grant per grantee, revoke by owner); every sharing
/// rule is the domain's.
#[derive(Default)]
struct Fake {
    connections: Mutex<HashMap<(String, String), PipedreamConnection>>,
    teams: Mutex<HashMap<String, TeamMembership>>,
    shares: Mutex<Vec<ConnectionShare>>,
    uses: Mutex<Vec<ShareUse>>,
}

/// The platform's answer: support for anyone in `support`, unanswerable
/// while `down`.
#[derive(Default)]
struct Roles {
    support: Mutex<Vec<String>>,
    down: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl SupportRoles for Roles {
    async fn is_support(&self, user: &MacroUserIdStr<'static>) -> anyhow::Result<bool> {
        if self.down.load(std::sync::atomic::Ordering::SeqCst) {
            anyhow::bail!("the platform did not answer");
        }
        Ok(self
            .support
            .lock()
            .unwrap()
            .iter()
            .any(|s| s == user.as_ref()))
    }
}

/// Nobody is support and the platform answers.
static NO_SUPPORT: std::sync::LazyLock<Roles> = std::sync::LazyLock::new(Roles::default);

impl Fake {
    /// OWNER and MEMBER on one team, OWNER connected to GitHub, OUTSIDER on
    /// another team, STAFF a support seat on OWNER's team.
    fn team_with_github() -> Self {
        let fake = Self::default();
        fake.connect(OWNER, GITHUB, "ca_owner");
        fake.join(OWNER, team(), false);
        fake.join(MEMBER, team(), false);
        fake.join(STAFF, team(), true);
        fake.join(OUTSIDER, other_team(), false);
        fake
    }

    fn connect(&self, who: &str, app: &str, account: &str) {
        self.connections.lock().unwrap().insert(
            (who.into(), app.into()),
            PipedreamConnection {
                user_id: user(who),
                app_slug: app.into(),
                server_name: "GitHub".into(),
                account_id: account.into(),
                enabled: true,
                provider: crate::domain::models::ConnectionProvider::Pipedream,
            },
        );
    }

    fn join(&self, who: &str, team_id: Uuid, staff_seat: bool) {
        self.teams.lock().unwrap().insert(
            who.into(),
            TeamMembership {
                team_id,
                staff_seat,
            },
        );
    }

    fn leave(&self, who: &str) {
        self.teams.lock().unwrap().remove(who);
    }
}

impl ConnectionStore for Fake {
    type Err = anyhow::Error;
    async fn save(&self, record: &PipedreamConnection) -> anyhow::Result<()> {
        self.connect(
            record.user_id.as_ref(),
            &record.app_slug,
            &record.account_id,
        );
        Ok(())
    }
    async fn load(
        &self,
        user_id: &MacroUserIdStr<'static>,
        app_slug: &str,
    ) -> anyhow::Result<Option<PipedreamConnection>> {
        Ok(self
            .connections
            .lock()
            .unwrap()
            .get(&(user_id.to_string(), app_slug.to_owned()))
            .cloned())
    }
    async fn delete(
        &self,
        user_id: &MacroUserIdStr<'static>,
        app_slug: &str,
    ) -> anyhow::Result<()> {
        self.connections
            .lock()
            .unwrap()
            .remove(&(user_id.to_string(), app_slug.to_owned()));
        Ok(())
    }
    async fn list(
        &self,
        user_id: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<Vec<PipedreamConnection>> {
        Ok(self
            .connections
            .lock()
            .unwrap()
            .values()
            .filter(|c| &c.user_id == user_id)
            .cloned()
            .collect())
    }
}

impl ConnectionShares for Fake {
    async fn membership(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<Option<TeamMembership>> {
        Ok(self.teams.lock().unwrap().get(user.as_ref()).copied())
    }
    async fn insert_share(&self, share: &ConnectionShare) -> anyhow::Result<()> {
        let mut shares = self.shares.lock().unwrap();
        for live in shares.iter_mut().filter(|live| {
            live.revoked_at.is_none()
                && live.owner_id == share.owner_id
                && live.same_place(share)
        }) {
            live.revoked_at = Some(share.created_at);
        }
        shares.push(share.clone());
        Ok(())
    }
    async fn revoke_share(
        &self,
        owner: &MacroUserIdStr<'static>,
        share_id: Uuid,
        now: DateTime<Utc>,
    ) -> anyhow::Result<bool> {
        let mut shares = self.shares.lock().unwrap();
        let Some(share) = shares
            .iter_mut()
            .find(|s| s.id == share_id && &s.owner_id == owner && s.revoked_at.is_none())
        else {
            return Ok(false);
        };
        share.revoked_at = Some(now);
        Ok(true)
    }
    async fn live_shares_of(
        &self,
        owner: &MacroUserIdStr<'static>,
        app_slug: &str,
    ) -> anyhow::Result<Vec<ConnectionShare>> {
        Ok(self
            .shares
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.revoked_at.is_none() && &s.owner_id == owner && s.app_slug == app_slug)
            .cloned()
            .collect())
    }
    async fn live_shares_reaching(
        &self,
        grantee: &MacroUserIdStr<'static>,
        team_id: Uuid,
    ) -> anyhow::Result<Vec<ConnectionShare>> {
        Ok(self
            .shares
            .lock()
            .unwrap()
            .iter()
            .filter(|s| {
                s.revoked_at.is_none()
                    && match &s.grantee {
                        ShareGrantee::Team => s.team_id == team_id,
                        ShareGrantee::Member(member) => member == grantee,
                    }
            })
            .cloned()
            .collect())
    }
    async fn record_use(&self, record: &ShareUse) -> anyhow::Result<()> {
        self.uses.lock().unwrap().push(record.clone());
        Ok(())
    }
    async fn finish_use(&self, id: Uuid, outcome: UseOutcome) -> anyhow::Result<()> {
        for used in self.uses.lock().unwrap().iter_mut().filter(|u| u.id == id) {
            used.outcome = outcome;
        }
        Ok(())
    }
    async fn share_use_counts(
        &self,
        shared: &SharedConnection,
        minute_ago: DateTime<Utc>,
        day_start: DateTime<Utc>,
    ) -> anyhow::Result<ShareUseCounts> {
        Ok(counts(
            &self.uses.lock().unwrap(),
            Some(shared.share_id),
            &shared.connection.user_id,
            &shared.connection.app_slug,
            &shared.connection.account_id,
            minute_ago,
            day_start,
        ))
    }
    async fn reserve_use(
        &self,
        record: &ShareUse,
        minute_ago: DateTime<Utc>,
        day_start: DateTime<Utc>,
    ) -> anyhow::Result<bool> {
        // The lock held across the count and the insert, as the store's
        // per-connection lock.
        let mut uses = self.uses.lock().unwrap();
        let counted = counts(
            &uses,
            record.share_id,
            &record.owner_id,
            &record.app_slug,
            &record.account_id,
            minute_ago,
            day_start,
        );
        if !within_limits(&counted, record.read_only) {
            return Ok(false);
        }
        uses.push(record.clone());
        Ok(true)
    }
    async fn delete_uses_before(&self, cutoff: DateTime<Utc>) -> anyhow::Result<u64> {
        let mut uses = self.uses.lock().unwrap();
        let before = uses.len();
        uses.retain(|u| u.used_at >= cutoff);
        Ok(u64::try_from(before - uses.len()).unwrap())
    }
    async fn uses_of(
        &self,
        _: &MacroUserIdStr<'static>,
        _: &str,
        _: u32,
    ) -> anyhow::Result<Vec<ShareUse>> {
        Ok(self.uses.lock().unwrap().clone())
    }
    async fn uses_by(&self, _: &MacroUserIdStr<'static>, _: u32) -> anyhow::Result<Vec<ShareUse>> {
        Ok(self.uses.lock().unwrap().clone())
    }
}

/// The store's count of uses that hold a share to its limits.
fn counts(
    uses: &[ShareUse],
    share_id: Option<Uuid>,
    owner: &MacroUserIdStr<'static>,
    app_slug: &str,
    account_id: &str,
    minute_ago: DateTime<Utc>,
    day_start: DateTime<Utc>,
) -> ShareUseCounts {
    let connection = || {
        uses.iter().filter(|u| {
            &u.owner_id == owner
                && u.app_slug == app_slug
                && u.account_id == account_id
                && u.outcome != UseOutcome::Refused
        })
    };
    let n = |count: usize| u32::try_from(count).unwrap();
    ShareUseCounts {
        last_minute: n(connection()
            .filter(|u| u.share_id == share_id && u.used_at >= minute_ago)
            .count()),
        connection_last_minute: n(connection().filter(|u| u.used_at >= minute_ago).count()),
        today: n(connection().filter(|u| u.used_at >= day_start).count()),
        writes_today: n(connection()
            .filter(|u| u.used_at >= day_start && !u.read_only)
            .count()),
    }
}

/// The provider marks READ_TOOL read-only and WRITE_TOOL not; it knows
/// nothing of anything else.
struct Metadata;

impl ActionMetadata for Metadata {
    async fn read_only(&self, _: &str, action: &str) -> anyhow::Result<Option<bool>> {
        Ok(match action {
            READ_TOOL => Some(true),
            WRITE_TOOL => Some(false),
            _ => None,
        })
    }
}

async fn share(fake: &Fake, grantee: ShareGrantee, mode: ShareMode) -> ConnectionShare {
    share_connection(
        fake,
        &*NO_SUPPORT,
        &user(OWNER),
        GITHUB,
        grantee,
        mode,
        now(),
    )
    .await
    .unwrap()
}

async fn authorize(fake: &Fake, principal: &str, action: &str) -> Result<UseGrant, UseRefusal> {
    authorize_with(fake, &NO_SUPPORT, principal, action).await
}

async fn authorize_with(
    fake: &Fake,
    roles: &Roles,
    principal: &str,
    action: &str,
) -> Result<UseGrant, UseRefusal> {
    authorize_connection_use(
        fake,
        &Metadata,
        roles,
        ConnectionUse {
            principal: &user(principal),
            owner: &user(OWNER),
            app_slug: GITHUB,
            action,
        },
    )
    .await
}

#[tokio::test]
async fn only_a_connection_owner_can_share_it() {
    let fake = Fake::team_with_github();
    let refused = share_connection(
        &fake,
        &*NO_SUPPORT,
        &user(MEMBER),
        GITHUB,
        ShareGrantee::Team,
        ShareMode::ReadWrite,
        now(),
    )
    .await;
    assert!(matches!(refused, Err(ShareError::NotConnected)));
    assert!(fake.shares.lock().unwrap().is_empty());
}

#[tokio::test]
async fn only_the_owner_can_revoke_a_share() {
    let fake = Fake::team_with_github();
    let made = share(&fake, ShareGrantee::Team, ShareMode::ReadWrite).await;

    let by_member = revoke_share(&fake, &user(MEMBER), made.id, now()).await;
    assert!(matches!(by_member, Err(ShareError::NotFound)));
    assert!(authorize(&fake, MEMBER, WRITE_TOOL).await.is_ok());

    revoke_share(&fake, &user(OWNER), made.id, now())
        .await
        .unwrap();
    assert!(matches!(
        authorize(&fake, MEMBER, WRITE_TOOL).await,
        Err(UseRefusal::NotShared)
    ));
}

#[tokio::test]
async fn grantees_must_be_on_the_owners_team() {
    let fake = Fake::team_with_github();
    let refused = share_connection(
        &fake,
        &*NO_SUPPORT,
        &user(OWNER),
        GITHUB,
        ShareGrantee::Member(user(OUTSIDER)),
        ShareMode::ReadOnly,
        now(),
    )
    .await;
    assert!(matches!(refused, Err(ShareError::NotTeamMember)));

    // A team-wide share does not reach another team.
    share(&fake, ShareGrantee::Team, ShareMode::ReadWrite).await;
    assert!(matches!(
        authorize(&fake, OUTSIDER, READ_TOOL).await,
        Err(UseRefusal::NotShared)
    ));
}

#[tokio::test]
async fn leaving_the_team_ends_the_grant() {
    let fake = Fake::team_with_github();
    share(
        &fake,
        ShareGrantee::Member(user(MEMBER)),
        ShareMode::ReadWrite,
    )
    .await;
    assert!(authorize(&fake, MEMBER, WRITE_TOOL).await.is_ok());

    fake.join(MEMBER, other_team(), false);
    assert!(matches!(
        authorize(&fake, MEMBER, WRITE_TOOL).await,
        Err(UseRefusal::NotShared)
    ));
    assert!(
        connection_shares(&fake, &*NO_SUPPORT, &user(OWNER), GITHUB)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn an_owner_who_leaves_the_team_stops_sharing() {
    let fake = Fake::team_with_github();
    share(&fake, ShareGrantee::Team, ShareMode::ReadWrite).await;
    fake.leave(OWNER);
    assert!(matches!(
        authorize(&fake, MEMBER, READ_TOOL).await,
        Err(UseRefusal::NotShared)
    ));
    assert!(
        shared_with(&fake, &*NO_SUPPORT, &user(MEMBER))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn staff_seats_neither_receive_nor_give_shares() {
    let fake = Fake::team_with_github();
    let to_staff = share_connection(
        &fake,
        &*NO_SUPPORT,
        &user(OWNER),
        GITHUB,
        ShareGrantee::Member(user(STAFF)),
        ShareMode::ReadWrite,
        now(),
    )
    .await;
    assert!(matches!(to_staff, Err(ShareError::StaffSeat)));

    // A team-wide share skips the staff seat.
    share(&fake, ShareGrantee::Team, ShareMode::ReadWrite).await;
    assert!(matches!(
        authorize(&fake, STAFF, READ_TOOL).await,
        Err(UseRefusal::NotShared)
    ));

    // A staff seat's own connection is never shared into the client team.
    fake.connect(STAFF, "hubspot", "ca_staff");
    let from_staff = share_connection(
        &fake,
        &*NO_SUPPORT,
        &user(STAFF),
        "hubspot",
        ShareGrantee::Team,
        ShareMode::ReadOnly,
        now(),
    )
    .await;
    assert!(matches!(from_staff, Err(ShareError::StaffSeat)));
}

#[tokio::test]
async fn read_only_refuses_writes_and_unknown_actions() {
    let fake = Fake::team_with_github();
    share(&fake, ShareGrantee::Team, ShareMode::ReadOnly).await;

    assert!(matches!(
        authorize(&fake, MEMBER, READ_TOOL).await,
        Ok(UseGrant::Shared {
            shared: SharedConnection {
                mode: ShareMode::ReadOnly,
                ..
            },
            read_only: true,
            ..
        })
    ));
    assert!(matches!(
        authorize(&fake, MEMBER, WRITE_TOOL).await,
        Err(UseRefusal::ReadOnly(tool)) if tool == WRITE_TOOL
    ));
    assert!(matches!(
        authorize(&fake, MEMBER, UNKNOWN_TOOL).await,
        Err(UseRefusal::ReadOnly(_))
    ));
}

#[tokio::test]
async fn read_write_runs_any_action_on_the_owners_account() {
    let fake = Fake::team_with_github();
    share(
        &fake,
        ShareGrantee::Member(user(MEMBER)),
        ShareMode::ReadWrite,
    )
    .await;
    let Ok(UseGrant::Shared { shared, .. }) = authorize(&fake, MEMBER, UNKNOWN_TOOL).await else {
        panic!("a read-write share runs any action");
    };
    assert_eq!(shared.connection.user_id, user(OWNER));
    assert_eq!(shared.connection.account_id, "ca_owner");
}

#[tokio::test]
async fn the_most_permissive_share_reaching_a_member_wins() {
    let fake = Fake::team_with_github();
    share(&fake, ShareGrantee::Team, ShareMode::ReadOnly).await;
    let member = share(
        &fake,
        ShareGrantee::Member(user(MEMBER)),
        ShareMode::ReadWrite,
    )
    .await;
    let Ok(UseGrant::Shared { shared, .. }) = authorize(&fake, MEMBER, WRITE_TOOL).await else {
        panic!("the member's read-write share applies");
    };
    assert_eq!(shared.share_id, member.id);
}

#[tokio::test]
async fn sharing_again_replaces_the_grant() {
    let fake = Fake::team_with_github();
    share(&fake, ShareGrantee::Team, ShareMode::ReadWrite).await;
    share(&fake, ShareGrantee::Team, ShareMode::ReadOnly).await;
    assert!(matches!(
        authorize(&fake, MEMBER, WRITE_TOOL).await,
        Err(UseRefusal::ReadOnly(_))
    ));
    assert_eq!(
        connection_shares(&fake, &*NO_SUPPORT, &user(OWNER), GITHUB)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn revocation_is_seen_by_the_next_call() {
    let fake = Fake::team_with_github();
    let made = share(&fake, ShareGrantee::Team, ShareMode::ReadWrite).await;
    assert_eq!(
        shared_with(&fake, &*NO_SUPPORT, &user(MEMBER))
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(authorize(&fake, MEMBER, WRITE_TOOL).await.is_ok());

    revoke_share(&fake, &user(OWNER), made.id, now())
        .await
        .unwrap();
    assert!(matches!(
        authorize(&fake, MEMBER, WRITE_TOOL).await,
        Err(UseRefusal::NotShared)
    ));
    assert!(
        shared_with(&fake, &*NO_SUPPORT, &user(MEMBER))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn disconnecting_or_reconnecting_another_account_ends_grants() {
    let fake = Fake::team_with_github();
    share(&fake, ShareGrantee::Team, ShareMode::ReadWrite).await;

    fake.connect(OWNER, GITHUB, "ca_owner_new");
    assert!(matches!(
        authorize(&fake, MEMBER, READ_TOOL).await,
        Err(UseRefusal::NotShared)
    ));

    fake.delete(&user(OWNER), GITHUB).await.unwrap();
    assert!(matches!(
        authorize(&fake, MEMBER, READ_TOOL).await,
        Err(UseRefusal::NotShared)
    ));
}

#[tokio::test]
async fn a_grantees_own_connection_wins_the_default_but_a_chosen_share_still_runs() {
    let fake = Fake::team_with_github();
    share(&fake, ShareGrantee::Team, ShareMode::ReadWrite).await;
    fake.connect(MEMBER, GITHUB, "ca_member");

    // A host choosing for them offers only their own.
    assert!(
        shared_with(&fake, &*NO_SUPPORT, &user(MEMBER))
            .await
            .unwrap()
            .is_empty()
    );
    // Every usable account is listed for a host that lets them choose.
    let usable = usable_connections(&fake, &*NO_SUPPORT, &user(MEMBER))
        .await
        .unwrap();
    assert_eq!(usable.own.len(), 1);
    assert_eq!(usable.own[0].account_id, "ca_member");
    assert_eq!(usable.shared.len(), 1);
    assert_eq!(usable.shared[0].connection.user_id, user(OWNER));
    // Choosing the share runs through the gate on the owner's account.
    match authorize(&fake, MEMBER, READ_TOOL).await {
        Ok(UseGrant::Shared { shared, .. }) => {
            assert_eq!(shared.connection.user_id, user(OWNER));
        }
        other => panic!("expected the share, got {other:?}"),
    }
}

#[tokio::test]
async fn one_shared_connection_per_app_the_earliest_winning() {
    let fake = Fake::team_with_github();
    const SECOND: &str = "macro|second@example.com";
    fake.join(SECOND, team(), false);
    fake.connect(SECOND, GITHUB, "ca_second");
    share(&fake, ShareGrantee::Team, ShareMode::ReadOnly).await;
    share_connection(
        &fake,
        &*NO_SUPPORT,
        &user(SECOND),
        GITHUB,
        ShareGrantee::Team,
        ShareMode::ReadWrite,
        now(),
    )
    .await
    .unwrap();

    let shared = shared_with(&fake, &*NO_SUPPORT, &user(MEMBER))
        .await
        .unwrap();
    assert_eq!(shared.len(), 1);
    assert_eq!(shared[0].connection.user_id, user(OWNER));
}

#[tokio::test]
async fn the_owner_uses_their_own_connection() {
    let fake = Fake::team_with_github();
    assert!(matches!(
        authorize(&fake, OWNER, WRITE_TOOL).await,
        Ok(UseGrant::Own(connection)) if connection.account_id == "ca_owner"
    ));
}

#[tokio::test]
async fn a_membership_the_platform_answers_as_support_neither_gives_nor_receives() {
    let fake = Fake::team_with_github();
    let roles = Roles::default();
    roles.support.lock().unwrap().push(MEMBER.to_owned());

    // No seat row, but the platform says support: refused as a grantee...
    let to_support = share_connection(
        &fake,
        &roles,
        &user(OWNER),
        GITHUB,
        ShareGrantee::Member(user(MEMBER)),
        ShareMode::ReadWrite,
        now(),
    )
    .await;
    assert!(matches!(to_support, Err(ShareError::StaffSeat)));
    share(&fake, ShareGrantee::Team, ShareMode::ReadWrite).await;
    assert!(matches!(
        authorize_with(&fake, &roles, MEMBER, READ_TOOL).await,
        Err(UseRefusal::NotShared)
    ));

    // ...and as an owner.
    fake.connect(MEMBER, "hubspot", "ca_member");
    let from_support = share_connection(
        &fake,
        &roles,
        &user(MEMBER),
        "hubspot",
        ShareGrantee::Team,
        ShareMode::ReadOnly,
        now(),
    )
    .await;
    assert!(matches!(from_support, Err(ShareError::StaffSeat)));
}

#[tokio::test]
async fn an_unanswerable_support_check_refuses_sharing_and_use() {
    let fake = Fake::team_with_github();
    share(&fake, ShareGrantee::Team, ShareMode::ReadWrite).await;
    let roles = Roles::default();
    roles.down.store(true, std::sync::atomic::Ordering::SeqCst);

    let shared = share_connection(
        &fake,
        &roles,
        &user(OWNER),
        GITHUB,
        ShareGrantee::Member(user(MEMBER)),
        ShareMode::ReadOnly,
        now(),
    )
    .await;
    assert!(matches!(shared, Err(ShareError::Unavailable(_))));
    assert!(matches!(
        authorize_with(&fake, &roles, MEMBER, READ_TOOL).await,
        Err(UseRefusal::Unavailable(_))
    ));
    assert!(shared_with(&fake, &roles, &user(MEMBER)).await.is_err());
}

fn used(fake: &Fake, share_id: Uuid, read_only: bool, outcome: UseOutcome, count: usize) {
    let shared = SharedConnection {
        share_id,
        connection: fake
            .connections
            .lock()
            .unwrap()
            .get(&(OWNER.to_owned(), GITHUB.to_owned()))
            .cloned()
            .unwrap(),
        mode: ShareMode::ReadWrite,
    };
    for _ in 0..count {
        fake.uses.lock().unwrap().push(use_record(
            &shared,
            &user(MEMBER),
            READ_TOOL,
            read_only,
            outcome,
        ));
    }
}

#[tokio::test]
async fn a_share_at_its_limit_refuses_the_grantee_but_never_the_owner() {
    let fake = Fake::team_with_github();
    let made = share(&fake, ShareGrantee::Team, ShareMode::ReadWrite).await;
    used(&fake, made.id, true, UseOutcome::Ok, 29);
    // Refusals do not count.
    used(&fake, made.id, true, UseOutcome::Refused, 5);
    assert!(authorize(&fake, MEMBER, READ_TOOL).await.is_ok());

    used(&fake, made.id, true, UseOutcome::Pending, 1);
    let refused = authorize(&fake, MEMBER, READ_TOOL).await;
    assert!(matches!(refused, Err(UseRefusal::Limit)));
    assert_eq!(
        refused.unwrap_err().to_string(),
        "This shared connection has reached its limit for now."
    );
    assert!(matches!(
        authorize(&fake, OWNER, WRITE_TOOL).await,
        Ok(UseGrant::Own(_))
    ));
}

#[tokio::test]
async fn writes_have_their_own_smaller_daily_limit() {
    let fake = Fake::team_with_github();
    let made = share(&fake, ShareGrantee::Team, ShareMode::ReadWrite).await;
    // Spread over the day, so the per-minute limit is not what refuses.
    let earlier = Utc::now() - Duration::minutes(2);
    used(
        &fake,
        made.id,
        false,
        UseOutcome::Ok,
        limits::CONNECTION_WRITES_PER_DAY as usize,
    );
    for used in fake.uses.lock().unwrap().iter_mut() {
        used.used_at = earlier.max(
            Utc::now()
                .date_naive()
                .and_hms_opt(0, 0, 0)
                .unwrap()
                .and_utc(),
        );
    }
    assert!(matches!(
        authorize(&fake, MEMBER, WRITE_TOOL).await,
        Err(UseRefusal::Limit)
    ));
    assert!(matches!(
        authorize(&fake, MEMBER, UNKNOWN_TOOL).await,
        Err(UseRefusal::Limit)
    ));
    // Read-only calls still run.
    assert!(authorize(&fake, MEMBER, READ_TOOL).await.is_ok());
}

#[tokio::test]
async fn use_records_older_than_thirty_days_are_pruned() {
    let fake = Fake::team_with_github();
    let made = share(&fake, ShareGrantee::Team, ShareMode::ReadWrite).await;
    used(&fake, made.id, true, UseOutcome::Ok, 2);
    fake.uses.lock().unwrap()[0].used_at = Utc::now() - Duration::days(31);
    assert_eq!(prune_share_uses(&fake, Utc::now()).await.unwrap(), 1);
    assert_eq!(fake.uses.lock().unwrap().len(), 1);
}

/// `count` uses through `share_id`, spread earlier today (more than a
/// minute ago, so only the daily limits see them).
fn used_earlier_today(fake: &Fake, share_id: Uuid, read_only: bool, count: usize) {
    let start = fake.uses.lock().unwrap().len();
    used(fake, share_id, read_only, UseOutcome::Ok, count);
    let day_start = Utc::now()
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .unwrap()
        .and_utc();
    let earlier = (Utc::now() - Duration::minutes(2)).max(day_start);
    for used in fake.uses.lock().unwrap()[start..].iter_mut() {
        used.used_at = earlier;
    }
}

#[tokio::test]
async fn shares_of_one_connection_reach_its_daily_limit_together() {
    let fake = Fake::team_with_github();
    let team_share = share(&fake, ShareGrantee::Team, ShareMode::ReadWrite).await;
    let member_share = share(
        &fake,
        ShareGrantee::Member(user(MEMBER)),
        ShareMode::ReadWrite,
    )
    .await;
    const SECOND: &str = "macro|second@example.com";
    fake.join(SECOND, team(), false);
    let half = limits::CONNECTION_PER_DAY as usize / 2;
    used_earlier_today(&fake, team_share.id, true, half);
    used_earlier_today(&fake, member_share.id, true, half - 1);
    // One call left on the connection today.
    assert!(authorize(&fake, SECOND, READ_TOOL).await.is_ok());
    used_earlier_today(&fake, team_share.id, true, 1);

    // Neither share has a day's worth alone, yet both are refused.
    assert!(matches!(
        authorize(&fake, MEMBER, READ_TOOL).await,
        Err(UseRefusal::Limit)
    ));
    assert!(matches!(
        authorize(&fake, SECOND, READ_TOOL).await,
        Err(UseRefusal::Limit)
    ));
    assert!(matches!(
        authorize(&fake, OWNER, WRITE_TOOL).await,
        Ok(UseGrant::Own(_))
    ));
}

#[tokio::test]
async fn shares_of_one_connection_share_a_per_minute_limit() {
    let fake = Fake::team_with_github();
    let team_share = share(&fake, ShareGrantee::Team, ShareMode::ReadWrite).await;
    let member_share = share(
        &fake,
        ShareGrantee::Member(user(MEMBER)),
        ShareMode::ReadWrite,
    )
    .await;
    const SECOND: &str = "macro|second@example.com";
    fake.join(SECOND, team(), false);
    // Each share under its own 30, the connection at 60 this minute.
    used(&fake, team_share.id, true, UseOutcome::Ok, 29);
    used(&fake, member_share.id, true, UseOutcome::Ok, 29);
    assert!(authorize(&fake, SECOND, READ_TOOL).await.is_ok());
    used(&fake, team_share.id, true, UseOutcome::Ok, 1);
    used(&fake, member_share.id, true, UseOutcome::Ok, 1);
    assert!(matches!(
        authorize(&fake, SECOND, READ_TOOL).await,
        Err(UseRefusal::Limit)
    ));
    assert!(matches!(
        authorize(&fake, MEMBER, READ_TOOL).await,
        Err(UseRefusal::Limit)
    ));
    assert!(matches!(
        authorize(&fake, OWNER, READ_TOOL).await,
        Ok(UseGrant::Own(_))
    ));
}

/// A call a share allows is on record as pending before it is returned to
/// be sent, whatever the share's mode, so it counts toward the limits at
/// once.
#[tokio::test]
async fn an_allowed_shared_call_is_recorded_pending_before_it_runs() {
    let fake = Fake::team_with_github();
    share(&fake, ShareGrantee::Team, ShareMode::ReadOnly).await;
    let Ok(UseGrant::Shared { use_id, .. }) = authorize(&fake, MEMBER, READ_TOOL).await else {
        panic!("a view-only share runs a read-only action");
    };
    let uses = fake.uses.lock().unwrap().clone();
    assert_eq!(uses.len(), 1);
    assert_eq!(uses[0].id, use_id);
    assert_eq!(uses[0].outcome, UseOutcome::Pending);
    assert!(uses[0].read_only);
    assert_eq!(uses[0].grantee_id, user(MEMBER));
}

const OUTLOOK: &str = "outlook";
const DRAFT: &str = "OUTLOOK_CREATE_DRAFT";
const SEND: &str = "OUTLOOK_SEND_EMAIL";

fn routine() -> Uuid {
    Uuid::from_u128(77)
}

/// Routines and their owners, as the host's routine store answers.
#[derive(Default)]
struct Routines(Mutex<HashMap<Uuid, String>>);

impl Routines {
    /// MEMBER owns routine(), routine 78 and routine 79; OUTSIDER owns 80.
    fn standard() -> Self {
        let routines = Self::default();
        for (id, owner) in [(77, MEMBER), (78, MEMBER), (79, STAFF), (80, OUTSIDER)] {
            routines.0.lock().unwrap().insert(Uuid::from_u128(id), owner.into());
        }
        routines
    }
}

#[async_trait::async_trait]
impl RoutineOwners for Routines {
    async fn owner_of(&self, routine_id: Uuid) -> anyhow::Result<Option<MacroUserIdStr<'static>>> {
        Ok(self.0.lock().unwrap().get(&routine_id).map(|owner| user(owner)))
    }
}

static ROUTINES: std::sync::LazyLock<Routines> = std::sync::LazyLock::new(Routines::standard);

/// OWNER (the teammate) connected Outlook; MEMBER owns a routine.
fn team_with_outlook() -> Fake {
    let fake = Fake::team_with_github();
    fake.connect(OWNER, OUTLOOK, "ca_mail");
    fake
}

async fn allow_routines(fake: &Fake, grantee: ShareGrantee, only: Option<Uuid>) -> ConnectionShare {
    share_for_routines(fake, &*NO_SUPPORT, &user(OWNER), OUTLOOK, grantee, only, now())
        .await
        .unwrap()
}

async fn routine_draft(
    fake: &Fake,
    routine_owner: &str,
    routine_id: Uuid,
    action: &str,
) -> Result<UseGrant, UseRefusal> {
    routine_draft_in(fake, &ROUTINES, routine_owner, routine_id, action).await
}

async fn routine_draft_in(
    fake: &Fake,
    routines: &Routines,
    routine_owner: &str,
    routine_id: Uuid,
    action: &str,
) -> Result<UseGrant, UseRefusal> {
    authorize_routine_draft(
        fake,
        &*NO_SUPPORT,
        routines,
        RoutineDraftUse {
            routine_owner: &user(routine_owner),
            routine_id,
            member: &user(OWNER),
            app_slug: OUTLOOK,
            action,
        },
    )
    .await
}

#[tokio::test]
async fn without_the_teammates_ok_a_routine_draft_is_refused_in_plain_words() {
    let fake = team_with_outlook();
    // A people share does not let routines in.
    share_connection(
        &fake,
        &*NO_SUPPORT,
        &user(OWNER),
        OUTLOOK,
        ShareGrantee::Team,
        ShareMode::ReadWrite,
        now(),
    )
    .await
    .unwrap();
    let refused = routine_draft(&fake, MEMBER, routine(), DRAFT).await;
    let Err(refusal @ UseRefusal::NoRoutineShare(_)) = refused else {
        panic!("expected a refusal, got {refused:?}");
    };
    assert_eq!(
        refusal.to_string(),
        "Nothing was sent: this teammate has not allowed team routines to create drafts in their Outlook. They can allow it in Settings, Connections, Outlook."
    );
    assert!(fake.uses.lock().unwrap().is_empty());
}

#[tokio::test]
async fn with_the_ok_a_routine_creates_a_draft_on_the_teammates_account_and_is_recorded() {
    let fake = team_with_outlook();
    let grant = allow_routines(&fake, ShareGrantee::Team, None).await;
    let Ok(UseGrant::Shared { shared, use_id, read_only }) =
        routine_draft(&fake, MEMBER, routine(), DRAFT).await
    else {
        panic!("the draft should be allowed");
    };
    assert_eq!(shared.share_id, grant.id);
    assert_eq!(shared.connection.user_id, user(OWNER));
    assert_eq!(shared.connection.account_id, "ca_mail");
    assert!(!read_only);
    let uses = fake.uses.lock().unwrap();
    assert_eq!(uses.len(), 1);
    assert_eq!(uses[0].id, use_id);
    assert_eq!(uses[0].grantee_id, user(MEMBER));
    assert_eq!(uses[0].outcome, UseOutcome::Pending);
}

#[tokio::test]
async fn a_routine_grant_never_sends_and_never_reaches_a_persons_ai() {
    let fake = team_with_outlook();
    allow_routines(&fake, ShareGrantee::Team, None).await;
    assert!(matches!(
        routine_draft(&fake, MEMBER, routine(), SEND).await,
        Err(UseRefusal::NotADraft(..))
    ));
    // Chat, sessions and MCP see nothing shared.
    assert!(
        shared_with(&fake, &*NO_SUPPORT, &user(MEMBER))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        authorize_connection_use(
            &fake,
            &Metadata,
            &*NO_SUPPORT,
            ConnectionUse {
                principal: &user(MEMBER),
                owner: &user(OWNER),
                app_slug: OUTLOOK,
                action: DRAFT,
            },
        )
        .await,
        Err(UseRefusal::NotShared)
    ));
}

#[tokio::test]
async fn a_grant_for_one_routine_or_one_member_reaches_only_it() {
    let fake = team_with_outlook();
    allow_routines(&fake, ShareGrantee::Member(user(MEMBER)), Some(routine())).await;
    assert!(routine_draft(&fake, MEMBER, routine(), DRAFT).await.is_ok());
    assert!(matches!(
        routine_draft(&fake, MEMBER, Uuid::from_u128(78), DRAFT).await,
        Err(UseRefusal::NoRoutineShare(_))
    ));
    fake.join(OUTSIDER, team(), false);
    assert!(matches!(
        routine_draft(&fake, OUTSIDER, Uuid::from_u128(80), DRAFT).await,
        Err(UseRefusal::NoRoutineShare(_))
    ));
}

#[tokio::test]
async fn revoking_leaving_the_team_or_a_support_seat_ends_a_routine_grant() {
    let fake = team_with_outlook();
    let grant = allow_routines(&fake, ShareGrantee::Team, None).await;
    assert!(matches!(
        routine_draft(&fake, STAFF, Uuid::from_u128(79), DRAFT).await,
        Err(UseRefusal::NoRoutineShare(_))
    ));
    fake.leave(MEMBER);
    assert!(routine_draft(&fake, MEMBER, routine(), DRAFT).await.is_err());
    fake.join(MEMBER, team(), false);
    assert!(routine_draft(&fake, MEMBER, routine(), DRAFT).await.is_ok());
    revoke_share(&fake, &user(OWNER), grant.id, now()).await.unwrap();
    assert!(matches!(
        routine_draft(&fake, MEMBER, routine(), DRAFT).await,
        Err(UseRefusal::NoRoutineShare(_))
    ));
}

#[tokio::test]
async fn a_routine_grant_lives_beside_a_people_grant() {
    let fake = team_with_outlook();
    let people = share_connection(
        &fake,
        &*NO_SUPPORT,
        &user(OWNER),
        OUTLOOK,
        ShareGrantee::Team,
        ShareMode::ReadOnly,
        now(),
    )
    .await
    .unwrap();
    let routines = allow_routines(&fake, ShareGrantee::Team, None).await;
    let live: Vec<Uuid> = connection_shares(&fake, &*NO_SUPPORT, &user(OWNER), OUTLOOK)
        .await
        .unwrap()
        .into_iter()
        .map(|share| share.id)
        .collect();
    assert_eq!(live, [people.id, routines.id]);
}

#[tokio::test]
async fn only_apps_with_drafts_take_a_routine_grant() {
    let fake = team_with_outlook();
    let refused =
        share_for_routines(&fake, &*NO_SUPPORT, &user(OWNER), GITHUB, ShareGrantee::Team, None, now())
            .await;
    assert!(matches!(refused, Err(ShareError::NoDrafts)));
}

#[tokio::test]
async fn another_owners_routine_id_is_refused() {
    let fake = team_with_outlook();
    allow_routines(&fake, ShareGrantee::Team, None).await;
    fake.join(OUTSIDER, team(), false);
    // OUTSIDER's run naming MEMBER's routine, and MEMBER's run naming
    // OUTSIDER's routine, are both refused before anything is recorded.
    let refused = routine_draft(&fake, OUTSIDER, routine(), DRAFT).await;
    assert!(matches!(refused, Err(UseRefusal::NotYourRoutine)), "{refused:?}");
    assert_eq!(
        refused.unwrap_err().to_string(),
        "Nothing was sent: this routine is not one of yours, or it was deleted."
    );
    assert!(matches!(
        routine_draft(&fake, MEMBER, Uuid::from_u128(80), DRAFT).await,
        Err(UseRefusal::NotYourRoutine)
    ));
    assert!(fake.uses.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_deleted_routine_id_is_refused_even_on_the_owners_own_mailbox() {
    let fake = team_with_outlook();
    fake.connect(MEMBER, OUTLOOK, "ca_member");
    allow_routines(&fake, ShareGrantee::Team, Some(routine())).await;
    let routines = Routines::standard();
    assert!(routine_draft_in(&fake, &routines, MEMBER, routine(), DRAFT).await.is_ok());
    routines.0.lock().unwrap().remove(&routine());
    assert!(matches!(
        routine_draft_in(&fake, &routines, MEMBER, routine(), DRAFT).await,
        Err(UseRefusal::NotYourRoutine)
    ));
    // Nor may it draft in its owner's own mailbox.
    assert!(matches!(
        authorize_routine_draft(
            &fake,
            &*NO_SUPPORT,
            &routines,
            RoutineDraftUse {
                routine_owner: &user(MEMBER),
                routine_id: routine(),
                member: &user(MEMBER),
                app_slug: OUTLOOK,
                action: DRAFT,
            },
        )
        .await,
        Err(UseRefusal::NotYourRoutine)
    ));
}

#[tokio::test]
async fn routines_that_cannot_be_looked_up_refuse_every_draft() {
    let fake = team_with_outlook();
    allow_routines(&fake, ShareGrantee::Team, None).await;
    assert!(matches!(
        authorize_routine_draft(
            &fake,
            &*NO_SUPPORT,
            &crate::domain::ports::NoRoutineOwners,
            RoutineDraftUse {
                routine_owner: &user(MEMBER),
                routine_id: routine(),
                member: &user(OWNER),
                app_slug: OUTLOOK,
                action: DRAFT,
            },
        )
        .await,
        Err(UseRefusal::Unavailable(_))
    ));
}

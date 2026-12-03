//! The seat-billing and invite-reward adapters as the authentication
//! service wires them (`OwnBillingSeatRelease`, `rewarder_for`), through
//! real team events: accepting an invite and removing a member.

use super::*;
use crate::domain::customer_repo::OwnBillingCustomers;
use crate::domain::invite_rewards::rewarder_for;
use crate::domain::open_seat_release::OwnBillingSeatRelease;

/// Accept an invite on a team service wired for `own_billing`; the rewards
/// the billing-backed rewarder was asked for.
async fn rewards_after_a_join(own_billing: bool) -> usize {
    let team_id = uuid::Uuid::from_u128(335);
    let invite_id = uuid::Uuid::from_u128(336);
    let user_id = MacroUserIdStr::parse_from_str("macro|member@example.com").unwrap();
    let team_repository = make_enterprise_join_team_repository(team_id, invite_id, &user_id);
    let billing_rewarder = Arc::new(RecordingInviteRewarder::default());
    let service = TeamServiceImpl::new(
        team_repository,
        MockCustomerRepository::default(),
        RecordingChannelService::default(),
        MockUserRolesAndPermissionsService::default(),
        Arc::new(MockNotificationIngress::new(HashSet::new())),
        NoOpCrmEnqueuer,
        NoOpTeamCrmSettingsRepository,
    )
    .with_invite_rewarder(rewarder_for(own_billing, billing_rewarder.clone()));

    service.join_team(&invite_id, &user_id).await.unwrap();

    billing_rewarder.events.lock().unwrap().len()
}

#[tokio::test]
async fn without_own_billing_accepting_an_invite_writes_no_reward() {
    assert_eq!(rewards_after_a_join(false).await, 0);
}

#[tokio::test]
async fn with_own_billing_accepting_an_invite_rewards_the_inviter() {
    assert_eq!(rewards_after_a_join(true).await, 1);
}

/// Remove a member from a team with no Stripe subscription, on a team
/// service wired for `own_billing`, behind seat billing that fails if it is
/// reached. Returns whether the removal succeeded, the seat releases the
/// billing saw, and the Stripe seat changes attempted.
async fn remove_a_member(own_billing: bool, billing_fails: bool) -> (bool, usize, usize) {
    let team_id = uuid::Uuid::from_u128(1);
    let owner_id = MacroUserIdStr::parse_from_str("macro|owner@example.com").unwrap();
    let member_id = MacroUserIdStr::parse_from_str("macro|member@example.com").unwrap();
    let mark_sent_calls: Arc<Mutex<Vec<Vec<uuid::Uuid>>>> = Arc::new(Mutex::new(Vec::new()));
    let mut team_repo = MockTeamRepository::new(Vec::new(), "Test Team", mark_sent_calls);
    team_repo.removed_member = Some(TeamMember {
        team_id,
        user_id: member_id.clone().into_owned(),
        role: TeamRole::Member,
        plan: SeatPlan::Premium,
    });
    let customer_repo = MockCustomerRepository::default();
    let increment_calls = customer_repo.increment_calls.clone();
    let decrement_calls = customer_repo.decrement_calls.clone();
    let billing = if billing_fails {
        RecordingOpenSeatRelease::failing()
    } else {
        RecordingOpenSeatRelease::default()
    };
    let service = TeamServiceImpl::new(
        team_repo,
        customer_repo,
        RecordingChannelService::default(),
        MockUserRolesAndPermissionsService::default(),
        Arc::new(MockNotificationIngress::new(HashSet::new())),
        NoOpCrmEnqueuer,
        NoOpTeamCrmSettingsRepository,
    )
    .with_open_seat_release(OwnBillingSeatRelease::new(billing.clone(), own_billing));

    let removed = service
        .remove_user_from_team(
            test_team_receipt::<AdminTeamRole>(team_id, &owner_id),
            &member_id,
        )
        .await
        .is_ok();

    let stripe_seat_changes =
        increment_calls.lock().unwrap().len() + decrement_calls.lock().unwrap().len();
    (removed, billing.releases().len(), stripe_seat_changes)
}

/// Without own billing, removing a member never reaches seat billing (so
/// billing that would fail cannot block the removal) and changes no Stripe
/// seat count.
#[tokio::test]
async fn without_own_billing_removing_a_member_touches_no_seat_billing() {
    assert_eq!(remove_a_member(false, true).await, (true, 0, 0));
    assert_eq!(remove_a_member(false, false).await, (true, 0, 0));
}

/// With own billing the release reaches billing, and its failure fails the
/// removal, as upstream has it.
#[tokio::test]
async fn with_own_billing_removing_a_member_releases_the_seat() {
    assert_eq!(remove_a_member(true, false).await, (true, 1, 0));
    let (removed, releases, _) = remove_a_member(true, true).await;
    assert!(!removed);
    assert_eq!(releases, 1);
}

/// Accept an invite to a team whose row carries a Stripe subscription id, on
/// a team service wired for `own_billing`, over a Stripe repository whose
/// seat increment fails if it is reached. Returns whether the join
/// succeeded and the Stripe seat changes attempted.
async fn join_a_subscribed_team(own_billing: bool) -> (bool, usize) {
    let team_id = uuid::Uuid::from_u128(1);
    let invite_id = uuid::Uuid::from_u128(2);
    let user_id = MacroUserIdStr::parse_from_str("macro|member@example.com").unwrap();
    let subscription_id: stripe::SubscriptionId = "sub_test".parse().unwrap();
    let mark_sent_calls: Arc<Mutex<Vec<Vec<uuid::Uuid>>>> = Arc::new(Mutex::new(Vec::new()));
    let mut team_repo = MockTeamRepository::new(Vec::new(), "Test Team", mark_sent_calls);
    team_repo.accepted_invite = Some(make_accepted_invite(team_id, invite_id, &user_id));
    team_repo.team_subscription_id = Some(subscription_id.clone());
    let stripe = MockCustomerRepository {
        subscription_id,
        fail_increment: true,
        ..Default::default()
    };
    let increment_calls = stripe.increment_calls.clone();
    let decrement_calls = stripe.decrement_calls.clone();
    let service = TeamServiceImpl::new(
        team_repo,
        OwnBillingCustomers::new(stripe, own_billing),
        RecordingChannelService::default(),
        MockUserRolesAndPermissionsService::default(),
        Arc::new(MockNotificationIngress::new(HashSet::new())),
        NoOpCrmEnqueuer,
        NoOpTeamCrmSettingsRepository,
    );

    let joined = service.join_team(&invite_id, &user_id).await.is_ok();

    let stripe_seat_changes =
        increment_calls.lock().unwrap().len() + decrement_calls.lock().unwrap().len();
    (joined, stripe_seat_changes)
}

/// Without own billing a join changes no Stripe seat count, even on a team
/// row that carries a subscription id, and a Stripe that would fail cannot
/// block the join.
#[tokio::test]
async fn without_own_billing_a_join_attempts_no_stripe_seat_change() {
    assert_eq!(join_a_subscribed_team(false).await, (true, 0));
}

/// With own billing the seat is added on Stripe, and its failure fails the
/// join, as upstream has it.
#[tokio::test]
async fn with_own_billing_a_join_adds_the_seat_on_stripe() {
    assert_eq!(join_a_subscribed_team(true).await, (false, 1));
}

/// What would charge or price is refused outright without own billing, and
/// reads answer that there is nothing; none of it reaches Stripe.
#[tokio::test]
async fn without_own_billing_the_customer_repository_charges_and_reads_nothing() {
    use crate::domain::customer_repo::CustomerRepository;
    let stripe = MockCustomerRepository::default();
    let move_seat_calls = stripe.move_seat_calls.clone();
    let schedule_calls = stripe.schedule_calls.clone();
    let customers = OwnBillingCustomers::new(stripe, false);
    let subscription: stripe::SubscriptionId = "sub_test".parse().unwrap();
    let member = MacroUserIdStr::parse_from_str("macro|member@example.com").unwrap();

    assert!(
        customers
            .move_seat(&subscription, SeatPlan::Premium, SeatPlan::Max)
            .await
            .is_err()
    );
    assert!(
        customers
            .upgrade_personal_plan(&subscription, SeatPlan::Max, false)
            .await
            .is_err()
    );
    customers
        .schedule_seat_plan(&subscription, &member, None)
        .await
        .unwrap();
    assert_eq!(
        customers
            .pending_seat_plan(&subscription, &member)
            .await
            .unwrap(),
        None
    );
    assert!(
        customers
            .renewed_seat_plans(&subscription)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(move_seat_calls.lock().unwrap().is_empty());
    assert!(schedule_calls.lock().unwrap().is_empty());
}

/// Remove a member from a team whose row carries a Stripe subscription id,
/// on a team service wired for `own_billing`, over a Stripe repository
/// whose seat decrement fails if it is reached. Returns whether the removal
/// succeeded and every Stripe call the removal attempted (seat counts,
/// seat schedules, pending and renewed plan reads).
async fn remove_from_a_subscribed_team(own_billing: bool) -> (bool, usize) {
    let team_id = uuid::Uuid::from_u128(1);
    let owner_id = MacroUserIdStr::parse_from_str("macro|owner@example.com").unwrap();
    let member_id = MacroUserIdStr::parse_from_str("macro|member@example.com").unwrap();
    let subscription_id: stripe::SubscriptionId = "sub_test".parse().unwrap();
    let mark_sent_calls: Arc<Mutex<Vec<Vec<uuid::Uuid>>>> = Arc::new(Mutex::new(Vec::new()));
    let mut team_repo = MockTeamRepository::new(Vec::new(), "Test Team", mark_sent_calls);
    team_repo.removed_member = Some(TeamMember {
        team_id,
        user_id: member_id.clone().into_owned(),
        role: TeamRole::Member,
        plan: SeatPlan::Premium,
    });
    team_repo.team_subscription_id = Some(subscription_id.clone());
    let stripe_repo = MockCustomerRepository {
        subscription_id,
        fail_decrement: true,
        ..Default::default()
    };
    let increment_calls = stripe_repo.increment_calls.clone();
    let decrement_calls = stripe_repo.decrement_calls.clone();
    let schedule_calls = stripe_repo.schedule_calls.clone();
    let pending_plans_calls = stripe_repo.pending_plans_calls.clone();
    let renewal_reads = stripe_repo.renewal_reads.clone();
    let service = TeamServiceImpl::new(
        team_repo,
        OwnBillingCustomers::new(stripe_repo, own_billing),
        RecordingChannelService::default(),
        MockUserRolesAndPermissionsService::default(),
        Arc::new(MockNotificationIngress::new(HashSet::new())),
        NoOpCrmEnqueuer,
        NoOpTeamCrmSettingsRepository,
    );

    let removed = service
        .remove_user_from_team(
            test_team_receipt::<AdminTeamRole>(team_id, &owner_id),
            &member_id,
        )
        .await
        .is_ok();

    let stripe_calls = increment_calls.lock().unwrap().len()
        + decrement_calls.lock().unwrap().len()
        + schedule_calls.lock().unwrap().len()
        + pending_plans_calls.lock().unwrap().len()
        + renewal_reads.load(Ordering::SeqCst);
    (removed, stripe_calls)
}

/// Without own billing a removal makes no Stripe call at all, even on a
/// team row that carries a subscription id, and a Stripe that would fail
/// cannot block the removal.
#[tokio::test]
async fn without_own_billing_a_removal_attempts_no_stripe_seat_change() {
    assert_eq!(remove_from_a_subscribed_team(false).await, (true, 0));
}

/// With own billing the seat is taken off Stripe, and its failure fails
/// the removal, as upstream has it.
#[tokio::test]
async fn with_own_billing_a_removal_takes_the_seat_off_stripe() {
    let (removed, stripe_calls) = remove_from_a_subscribed_team(true).await;
    assert!(!removed);
    assert!(stripe_calls >= 1);
}

/// Join by invite link (the direct join, which adds its own seat) a team
/// whose row carries a Stripe subscription id, over a Stripe repository
/// whose seat increment fails if it is reached. Returns whether the join
/// succeeded and the Stripe seat changes attempted.
async fn join_a_subscribed_team_by_link(own_billing: bool) -> (bool, usize) {
    use crate::domain::model::{TeamInviteLinkTeam, TeamInviteLinkToken};
    use crate::domain::team_repo::TeamInviteLinkService;
    let team_id = uuid::Uuid::from_u128(0x1_1000);
    let joiner = MacroUserIdStr::parse_from_str("macro|joiner@example.com").unwrap();
    let subscription_id: stripe::SubscriptionId = "sub_test".parse().unwrap();
    let token = TeamInviteLinkToken::generate();
    let mut team_repo =
        MockTeamRepository::new(Vec::new(), "Acme", Arc::new(Mutex::new(Vec::new())))
            .with_caller_team_role(Some(TeamRole::Member))
            .with_allow_non_admin_invites(true);
    *team_repo.invite_link.lock().unwrap() = Some(token);
    team_repo.invite_link_team = Some(TeamInviteLinkTeam {
        team_id,
        team_name: "Acme".to_string(),
    });
    team_repo.add_user_to_team_result = Some(TeamMember {
        team_id,
        user_id: joiner.clone(),
        role: TeamRole::Member,
        plan: SeatPlan::Premium,
    });
    team_repo.team_subscription_id = Some(subscription_id.clone());
    let stripe_repo = MockCustomerRepository {
        subscription_id,
        fail_increment: true,
        ..Default::default()
    };
    let increment_calls = stripe_repo.increment_calls.clone();
    let decrement_calls = stripe_repo.decrement_calls.clone();
    let service = TeamServiceImpl::new(
        team_repo,
        OwnBillingCustomers::new(stripe_repo, own_billing),
        RecordingChannelService::default(),
        MockUserRolesAndPermissionsService::default(),
        Arc::new(MockNotificationIngress::new(HashSet::new())),
        NoOpCrmEnqueuer,
        NoOpTeamCrmSettingsRepository,
    );

    let joined = service
        .join_team_by_invite_link(&token, &joiner)
        .await
        .is_ok();

    let stripe_seat_changes =
        increment_calls.lock().unwrap().len() + decrement_calls.lock().unwrap().len();
    (joined, stripe_seat_changes)
}

#[tokio::test]
async fn without_own_billing_a_link_join_attempts_no_stripe_seat_change() {
    assert_eq!(join_a_subscribed_team_by_link(false).await, (true, 0));
}

#[tokio::test]
async fn with_own_billing_a_link_join_adds_the_seat_on_stripe() {
    assert_eq!(join_a_subscribed_team_by_link(true).await, (false, 1));
}

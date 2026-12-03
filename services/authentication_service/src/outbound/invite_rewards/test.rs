use std::sync::Mutex;

use ai_billing::domain::{BillingError, CreditGrant, Entitlement, PlanTier};
use macro_uuid::Uuid;
use referral::domain::ports::ReferralRewarder;

use super::*;

type Result<T> = std::result::Result<T, BillingError>;

fn user(email: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from_email(email).unwrap()
}

/// Everyone is on this plan.
struct FixedEntitlement(Entitlement);

impl EntitlementSource for FixedEntitlement {
    async fn entitlement(&self, _user: &MacroUserIdStr<'_>) -> Result<Entitlement> {
        Ok(self.0.clone())
    }

    async fn stripe_customer_id(&self, _user: &MacroUserIdStr<'_>) -> Result<Option<String>> {
        Ok(None)
    }

    async fn team_payer(&self, _team_id: Uuid) -> Result<Option<MacroUserIdStr<'static>>> {
        Ok(None)
    }
}

/// Every reward written, as credit or as free allowance.
#[derive(Default)]
struct Books {
    grants: Mutex<Vec<String>>,
    bonuses: Mutex<Vec<String>>,
}

impl Books {
    fn written(&self) -> usize {
        self.grants.lock().unwrap().len() + self.bonuses.lock().unwrap().len()
    }
}

impl CreditGrantRepo for &'static Books {
    async fn record_credit_grant(
        &self,
        payer: &MacroUserIdStr<'_>,
        _grant: &CreditGrant,
    ) -> Result<bool> {
        self.grants.lock().unwrap().push(payer.to_string());
        Ok(true)
    }

    async fn credit_grant_balance_cents(&self, _payer: &MacroUserIdStr<'_>) -> Result<i64> {
        Ok(0)
    }
}

impl FreeAllowanceBonusRepo for &'static Books {
    async fn record_free_allowance_bonus(
        &self,
        user: &MacroUserIdStr<'_>,
        _id: Uuid,
        _cost_cents: i64,
        _note: &str,
    ) -> Result<bool> {
        self.bonuses.lock().unwrap().push(user.to_string());
        Ok(true)
    }
}

fn rewards(
    tier: PlanTier,
    prepaid: bool,
) -> (
    &'static Books,
    BillingInviteRewards<FixedEntitlement, &'static Books, &'static Books>,
) {
    let books: &'static Books = Box::leak(Box::default());
    let entitlement = Entitlement::personal(user("inviter@acme.com"), tier);
    let rewards = BillingInviteRewards::new(InviteRewardService::new(
        FixedEntitlement(entitlement),
        books,
        books,
    ))
    .with_prepaid_required(prepaid);
    (books, rewards)
}

fn joined(key: &str) -> InviteRewardEvent {
    InviteRewardEvent {
        inviter: user("inviter@acme.com"),
        joined: user("joined@acme.com"),
        event_key: key.to_owned(),
    }
}

#[tokio::test]
async fn a_prepaid_deployment_writes_no_invite_or_referral_reward() {
    for tier in [PlanTier::Free, PlanTier::Premium] {
        let (books, rewards) = rewards(tier, true);

        rewards
            .reward_inviter(joined("team-invite:1"))
            .await
            .unwrap();
        rewards
            .reward_referrer(
                user("inviter@acme.com"),
                user("joined@acme.com"),
                "referral:1".to_owned(),
            )
            .await
            .unwrap();

        assert_eq!(books.written(), 0);
    }
}

#[tokio::test]
async fn without_prepaid_each_join_and_referral_writes_its_reward() {
    let (books, rewards) = rewards(PlanTier::Free, false);

    rewards
        .reward_inviter(joined("team-invite:1"))
        .await
        .unwrap();
    rewards
        .reward_referrer(
            user("inviter@acme.com"),
            user("joined@acme.com"),
            "referral:1".to_owned(),
        )
        .await
        .unwrap();

    assert_eq!(books.bonuses.lock().unwrap().len(), 2);
    assert!(books.grants.lock().unwrap().is_empty());
}

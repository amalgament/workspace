//! Contains the domain logic for teams handling the customers

use std::collections::HashMap;

use macro_user_id::user_id::MacroUserIdStr;

use crate::domain::model::{
    CustomerError, ItemChangeSettlement, ItemChangeStatus, ItemProration, ItemQuantityChange,
    ItemRemoval, PriceInfo, ScheduledSeatPlan, SeatPlan, SubscriptionItemView, SubscriptionTerms,
};

/// The CustomerRepository defines a set of actions to perform on customer data
///
/// A team subscription carries one seat item per [`SeatPlan`] in use, each
/// with `quantity` = the members on that plan. Implementations add the item
/// when the first seat on a plan appears and drop it when the last one goes.
pub trait CustomerRepository: Clone + Send + Sync + 'static {
    /// Keeps one team's billing reconciliation and seat changes serialized across replicas.
    /// Dropping the guard releases the lock, including on errors or cancellation.
    type TeamBillingGuard: Send;

    /// Acquire before reading or changing effective membership plans or renewal facts.
    fn lock_team_billing(
        &self,
        team_id: &uuid::Uuid,
    ) -> impl Future<Output = Result<Self::TeamBillingGuard, CustomerError>> + Send;

    /// Read only this user's plan from an attached, Macro-owned schedule.
    fn scheduled_seat_plan(
        &self,
        subscription: &stripe::SubscriptionId,
        schedule: &stripe::SubscriptionScheduleId,
        user: &MacroUserIdStr<'_>,
    ) -> impl Future<Output = Result<Option<ScheduledSeatPlan>, CustomerError>> + Send;

    /// Read this member's pending change from the subscription's attached schedule.
    /// Already applied phases do not count as pending changes.
    fn pending_seat_plan(
        &self,
        subscription: &stripe::SubscriptionId,
        user: &MacroUserIdStr<'_>,
    ) -> impl Future<Output = Result<Option<ScheduledSeatPlan>, CustomerError>> + Send;

    /// Read all pending seat changes from the attached, Macro-owned schedule.
    /// Already applied phases do not count as pending changes.
    fn pending_seat_plans(
        &self,
        subscription: &stripe::SubscriptionId,
    ) -> impl Future<Output = Result<HashMap<String, ScheduledSeatPlan>, CustomerError>> + Send;

    /// Mark subscription as a team subscription
    fn convert_subscription_to_team(
        &self,
        subscription_id: &stripe::SubscriptionId,
        team_id: &uuid::Uuid,
        team_owner_id: &MacroUserIdStr<'_>,
    ) -> impl Future<Output = Result<(), CustomerError>> + Send;

    /// The customer's active subscription, or their trialing one when none is
    /// active. `None` when they have neither.
    fn get_subscription_id_for_customer(
        &self,
        customer_id: &stripe::CustomerId,
    ) -> impl Future<Output = Result<Option<stripe::SubscriptionId>, CustomerError>> + Send;

    /// Add `amount` seats on `plan` to a subscription.
    fn increment_seat_count(
        &self,
        subscription_id: &stripe::SubscriptionId,
        plan: SeatPlan,
        amount: u64,
    ) -> impl Future<Output = Result<(), CustomerError>> + Send;

    /// Remove `amount` seats on `plan` from a subscription.
    ///
    /// Implementations must not let the subscription's total seat count
    /// drop below one.
    fn decrement_seat_count(
        &self,
        subscription_id: &stripe::SubscriptionId,
        plan: SeatPlan,
        amount: u64,
    ) -> impl Future<Output = Result<(), CustomerError>> + Send;

    /// Move one seat from `from` to `to`, invoicing the proration at once.
    /// Both items change in a single update so the customer sees one
    /// adjustment.
    fn move_seat(
        &self,
        subscription_id: &stripe::SubscriptionId,
        from: SeatPlan,
        to: SeatPlan,
    ) -> impl Future<Output = Result<(), CustomerError>> + Send;

    /// Schedule a seat downgrade at renewal, or cancel that seat's pending change.
    /// Current prices and entitlements remain unchanged.
    fn schedule_seat_plan(
        &self,
        subscription: &stripe::SubscriptionId,
        user: &MacroUserIdStr<'_>,
        plan: Option<SeatPlan>,
    ) -> impl Future<Output = Result<(), CustomerError>> + Send;

    /// Cancel any pending downgrade and replace the personal price atomically with
    /// respect to other provider mutations, invoicing proration immediately.
    ///
    /// When `end_trial` is set, end an in-progress trial and start the new plan's
    /// billing cycle now. A Max upgrade sets this while the subscription is still
    /// trialing so the trial cannot move onto the Max price.
    fn upgrade_personal_plan(
        &self,
        subscription: &stripe::SubscriptionId,
        plan: SeatPlan,
        end_trial: bool,
    ) -> impl Future<Output = Result<(), CustomerError>> + Send;

    /// Member plans whose scheduled phase has actually started at the provider.
    fn renewed_seat_plans(
        &self,
        subscription: &stripe::SubscriptionId,
    ) -> impl Future<Output = Result<Vec<(String, SeatPlan)>, CustomerError>> + Send;

    /// Acknowledge successfully applied renewal changes; retries remain safe.
    fn acknowledge_renewed_seat_plans(
        &self,
        subscription: &stripe::SubscriptionId,
    ) -> impl Future<Output = Result<(), CustomerError>> + Send;

    /// Replay an internally generated operation key before resolving current
    /// subscription/prices. Returns false only if no charge was attempted.
    fn replay_item_change(
        &self,
        idempotency_key: &str,
    ) -> impl Future<Output = Result<bool, CustomerError>> + Send;

    /// Apply every change to the subscription in ONE update, billed as
    /// `proration` says (through the schedule, when one is attached, like seat
    /// changes). A declined payment fails with [`CustomerError::PaymentFailed`]
    /// and changes nothing. A change that would take a price below zero fails
    /// with [`CustomerError::QuantityBelowZero`] before anything is sent.
    /// `idempotency_key` names this one logical change: a retry with the same
    /// key after it was applied is a no-op.
    fn change_item_quantities(
        &self,
        subscription_id: &stripe::SubscriptionId,
        changes: Vec<ItemQuantityChange>,
        proration: ItemProration,
        idempotency_key: &str,
    ) -> impl Future<Output = Result<(), CustomerError>> + Send;

    /// Create a price of its own for one computer, a copy of `base` (same
    /// product, amount, currency and interval) carrying `computer_id` in its
    /// metadata. A subscription cannot hold two items of one price, so each
    /// computer's item bills its own price. Idempotent by `idempotency_key`.
    fn create_computer_price(
        &self,
        base: &stripe::PriceId,
        computer_id: &str,
        idempotency_key: &str,
    ) -> impl Future<Output = Result<stripe::PriceId, CustomerError>> + Send;

    /// Add one item of `computer_price` carrying `computer_id` in its
    /// metadata, plus `extra` quantity changes, in ONE update billed as
    /// `proration` says, like [`Self::change_item_quantities`].
    fn add_computer_item(
        &self,
        subscription_id: &stripe::SubscriptionId,
        computer_price: &stripe::PriceId,
        computer_id: &str,
        extra: Vec<ItemQuantityChange>,
        proration: ItemProration,
        idempotency_key: &str,
    ) -> impl Future<Output = Result<(), CustomerError>> + Send;

    /// Remove one item without proration. An item already gone is
    /// [`ItemRemoval::AlreadyGone`].
    fn remove_subscription_item(
        &self,
        subscription_id: &stripe::SubscriptionId,
        item_id: &stripe::SubscriptionItemId,
        idempotency_key: &str,
    ) -> impl Future<Output = Result<ItemRemoval, CustomerError>> + Send;

    /// Every item on the subscription, all pages.
    fn subscription_items(
        &self,
        subscription_id: &stripe::SubscriptionId,
    ) -> impl Future<Output = Result<Vec<SubscriptionItemView>, CustomerError>> + Send;

    /// End an item change whose outcome stayed unknown: if it reached the
    /// subscription it is [`ItemChangeSettlement::Applied`]; otherwise its
    /// receipt is abandoned so no later replay can send it. With no receipt
    /// yet, an abandoned one is written on `fence` (under its guard), so a
    /// send still on its way can never charge later.
    fn settle_item_change(
        &self,
        idempotency_key: &str,
        fence: Option<&stripe::SubscriptionId>,
    ) -> impl Future<Output = Result<ItemChangeSettlement, CustomerError>> + Send;

    /// Where the change keyed `idempotency_key` stands; `None` when it was never sent.
    fn item_change_status(
        &self,
        idempotency_key: &str,
    ) -> impl Future<Output = Result<Option<ItemChangeStatus>, CustomerError>> + Send;

    /// The subscription's current period end, interval and currency.
    fn subscription_terms(
        &self,
        subscription_id: &stripe::SubscriptionId,
    ) -> impl Future<Output = Result<SubscriptionTerms, CustomerError>> + Send;

    /// What a price charges per unit.
    fn price(
        &self,
        price_id: &stripe::PriceId,
    ) -> impl Future<Output = Result<PriceInfo, CustomerError>> + Send;

    /// Cancels a subscription immediately. A subscription that is already
    /// cancelled or no longer exists counts as cancelled.
    fn cancel_subscription(
        &self,
        subscription_id: &stripe::SubscriptionId,
    ) -> impl Future<Output = Result<(), CustomerError>> + Send;
}

/// Amalgament: the customer repository as a deployment runs it. Where the
/// deployment bills through its own Stripe account (`own_billing`), every
/// call goes to `inner`, as upstream wires it. Elsewhere nothing reaches
/// `inner` but the team billing lock, which is this service's own database
/// lock:
///
/// - reads answer that there is nothing (no subscription, no pending or
///   renewed plan, no item);
/// - seat bookkeeping a team event makes on its way (seat counts, a pending
///   seat change, marking or cancelling a subscription) does nothing and
///   succeeds, so a join or a removal is never blocked by billing that is
///   not this deployment's;
/// - anything that would charge or price (moving a seat, a plan upgrade,
///   item changes, computer items) is refused.
#[derive(Clone, Debug)]
pub struct OwnBillingCustomers<C> {
    inner: C,
    own_billing: bool,
}

impl<C> OwnBillingCustomers<C> {
    /// Wrap `inner`, inert unless `own_billing`.
    pub fn new(inner: C, own_billing: bool) -> Self {
        Self { inner, own_billing }
    }

    fn refused<T>() -> Result<T, CustomerError> {
        Err(CustomerError::StorageLayerError(anyhow::anyhow!(
            "this deployment does not bill through its own Stripe account"
        )))
    }
}

impl<C: CustomerRepository> CustomerRepository for OwnBillingCustomers<C> {
    type TeamBillingGuard = C::TeamBillingGuard;

    async fn lock_team_billing(
        &self,
        team_id: &uuid::Uuid,
    ) -> Result<Self::TeamBillingGuard, CustomerError> {
        self.inner.lock_team_billing(team_id).await
    }

    async fn scheduled_seat_plan(
        &self,
        subscription: &stripe::SubscriptionId,
        schedule: &stripe::SubscriptionScheduleId,
        user: &MacroUserIdStr<'_>,
    ) -> Result<Option<ScheduledSeatPlan>, CustomerError> {
        if !self.own_billing {
            return Ok(None);
        }
        self.inner
            .scheduled_seat_plan(subscription, schedule, user)
            .await
    }

    async fn pending_seat_plan(
        &self,
        subscription: &stripe::SubscriptionId,
        user: &MacroUserIdStr<'_>,
    ) -> Result<Option<ScheduledSeatPlan>, CustomerError> {
        if !self.own_billing {
            return Ok(None);
        }
        self.inner.pending_seat_plan(subscription, user).await
    }

    async fn pending_seat_plans(
        &self,
        subscription: &stripe::SubscriptionId,
    ) -> Result<HashMap<String, ScheduledSeatPlan>, CustomerError> {
        if !self.own_billing {
            return Ok(HashMap::new());
        }
        self.inner.pending_seat_plans(subscription).await
    }

    async fn convert_subscription_to_team(
        &self,
        subscription_id: &stripe::SubscriptionId,
        team_id: &uuid::Uuid,
        team_owner_id: &MacroUserIdStr<'_>,
    ) -> Result<(), CustomerError> {
        if !self.own_billing {
            return Ok(());
        }
        self.inner
            .convert_subscription_to_team(subscription_id, team_id, team_owner_id)
            .await
    }

    async fn get_subscription_id_for_customer(
        &self,
        customer_id: &stripe::CustomerId,
    ) -> Result<Option<stripe::SubscriptionId>, CustomerError> {
        if !self.own_billing {
            return Ok(None);
        }
        self.inner
            .get_subscription_id_for_customer(customer_id)
            .await
    }

    async fn increment_seat_count(
        &self,
        subscription_id: &stripe::SubscriptionId,
        plan: SeatPlan,
        amount: u64,
    ) -> Result<(), CustomerError> {
        if !self.own_billing {
            return Ok(());
        }
        self.inner
            .increment_seat_count(subscription_id, plan, amount)
            .await
    }

    async fn decrement_seat_count(
        &self,
        subscription_id: &stripe::SubscriptionId,
        plan: SeatPlan,
        amount: u64,
    ) -> Result<(), CustomerError> {
        if !self.own_billing {
            return Ok(());
        }
        self.inner
            .decrement_seat_count(subscription_id, plan, amount)
            .await
    }

    async fn move_seat(
        &self,
        subscription_id: &stripe::SubscriptionId,
        from: SeatPlan,
        to: SeatPlan,
    ) -> Result<(), CustomerError> {
        if !self.own_billing {
            return Self::refused();
        }
        self.inner.move_seat(subscription_id, from, to).await
    }

    async fn schedule_seat_plan(
        &self,
        subscription: &stripe::SubscriptionId,
        user: &MacroUserIdStr<'_>,
        plan: Option<SeatPlan>,
    ) -> Result<(), CustomerError> {
        if !self.own_billing {
            return Ok(());
        }
        self.inner
            .schedule_seat_plan(subscription, user, plan)
            .await
    }

    async fn upgrade_personal_plan(
        &self,
        subscription: &stripe::SubscriptionId,
        plan: SeatPlan,
        end_trial: bool,
    ) -> Result<(), CustomerError> {
        if !self.own_billing {
            return Self::refused();
        }
        self.inner
            .upgrade_personal_plan(subscription, plan, end_trial)
            .await
    }

    async fn renewed_seat_plans(
        &self,
        subscription: &stripe::SubscriptionId,
    ) -> Result<Vec<(String, SeatPlan)>, CustomerError> {
        if !self.own_billing {
            return Ok(Vec::new());
        }
        self.inner.renewed_seat_plans(subscription).await
    }

    async fn acknowledge_renewed_seat_plans(
        &self,
        subscription: &stripe::SubscriptionId,
    ) -> Result<(), CustomerError> {
        if !self.own_billing {
            return Ok(());
        }
        self.inner
            .acknowledge_renewed_seat_plans(subscription)
            .await
    }

    async fn replay_item_change(&self, idempotency_key: &str) -> Result<bool, CustomerError> {
        if !self.own_billing {
            // No charge was attempted, and none will be.
            return Ok(false);
        }
        self.inner.replay_item_change(idempotency_key).await
    }

    async fn change_item_quantities(
        &self,
        subscription_id: &stripe::SubscriptionId,
        changes: Vec<ItemQuantityChange>,
        proration: ItemProration,
        idempotency_key: &str,
    ) -> Result<(), CustomerError> {
        if !self.own_billing {
            return Self::refused();
        }
        self.inner
            .change_item_quantities(subscription_id, changes, proration, idempotency_key)
            .await
    }

    async fn create_computer_price(
        &self,
        base: &stripe::PriceId,
        computer_id: &str,
        idempotency_key: &str,
    ) -> Result<stripe::PriceId, CustomerError> {
        if !self.own_billing {
            return Self::refused();
        }
        self.inner
            .create_computer_price(base, computer_id, idempotency_key)
            .await
    }

    async fn add_computer_item(
        &self,
        subscription_id: &stripe::SubscriptionId,
        computer_price: &stripe::PriceId,
        computer_id: &str,
        extra: Vec<ItemQuantityChange>,
        proration: ItemProration,
        idempotency_key: &str,
    ) -> Result<(), CustomerError> {
        if !self.own_billing {
            return Self::refused();
        }
        self.inner
            .add_computer_item(
                subscription_id,
                computer_price,
                computer_id,
                extra,
                proration,
                idempotency_key,
            )
            .await
    }

    async fn remove_subscription_item(
        &self,
        subscription_id: &stripe::SubscriptionId,
        item_id: &stripe::SubscriptionItemId,
        idempotency_key: &str,
    ) -> Result<ItemRemoval, CustomerError> {
        if !self.own_billing {
            return Self::refused();
        }
        self.inner
            .remove_subscription_item(subscription_id, item_id, idempotency_key)
            .await
    }

    async fn subscription_items(
        &self,
        subscription_id: &stripe::SubscriptionId,
    ) -> Result<Vec<SubscriptionItemView>, CustomerError> {
        if !self.own_billing {
            return Ok(Vec::new());
        }
        self.inner.subscription_items(subscription_id).await
    }

    async fn settle_item_change(
        &self,
        idempotency_key: &str,
        fence: Option<&stripe::SubscriptionId>,
    ) -> Result<ItemChangeSettlement, CustomerError> {
        if !self.own_billing {
            return Self::refused();
        }
        self.inner.settle_item_change(idempotency_key, fence).await
    }

    async fn item_change_status(
        &self,
        idempotency_key: &str,
    ) -> Result<Option<ItemChangeStatus>, CustomerError> {
        if !self.own_billing {
            return Ok(None);
        }
        self.inner.item_change_status(idempotency_key).await
    }

    async fn subscription_terms(
        &self,
        subscription_id: &stripe::SubscriptionId,
    ) -> Result<SubscriptionTerms, CustomerError> {
        if !self.own_billing {
            return Self::refused();
        }
        self.inner.subscription_terms(subscription_id).await
    }

    async fn price(&self, price_id: &stripe::PriceId) -> Result<PriceInfo, CustomerError> {
        if !self.own_billing {
            return Self::refused();
        }
        self.inner.price(price_id).await
    }

    async fn cancel_subscription(
        &self,
        subscription_id: &stripe::SubscriptionId,
    ) -> Result<(), CustomerError> {
        if !self.own_billing {
            return Ok(());
        }
        self.inner.cancel_subscription(subscription_id).await
    }
}

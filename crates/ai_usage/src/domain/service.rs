//! The cost service: resolves pricing, records usage, and answers queries.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, LazyLock, RwLock};
use std::time::Duration;

use chrono::Utc;
use tokio_util::sync::CancellationToken;

use super::counting::{AiUsageEnforcement, is_platform_overhead};
use super::ports::*;

/// The admin policy for usage reporting and price changes: the configured
/// staff domain ([`macro_user_id::staff`]). With none configured, nobody.
fn require_admin(actor: &macro_user_id::user_id::MacroUserIdStr<'_>) -> Result<()> {
    if actor.is_macro_staff() {
        Ok(())
    } else {
        Err(UsageError::Forbidden)
    }
}

/// Usage paid for by an agent's own API key never counts toward a quota, and
/// platform overhead ([`is_platform_overhead`]) is the platform's own cost.
fn counts(enforcement: AiUsageEnforcement, event: &UsageEvent) -> bool {
    event.agent_api_key_id.is_none()
        && !is_platform_overhead(event.feature)
        && enforcement.should_count(&event.user, event.feature)
}

/// The cost service. Generic over the storage [`UsageRepo`].
///
/// Implements:
/// - [`UsageRecorder`] for the agent crate (fire-and-forget recording), and
/// - [`UsageService`] for the inbound admin API (querying and re-pricing).
#[derive(Clone)]
pub struct UsageServiceImpl<Repo> {
    repo: Repo,
    enforcement: AiUsageEnforcement,
    /// Priced keys: the process's [`PriceIndex::global`] unless a test
    /// gives its own. Empty until a load succeeds, so nothing billable runs
    /// before prices are known.
    prices: Arc<PriceIndex>,
}

/// How far below a gateway's reported cost our own price may fall before it
/// is an error: 1%.
const GATEWAY_COST_TOLERANCE: f64 = 0.01;

/// What reconciling a gateway call's reported cost against our price found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayCostCheck {
    /// Our price is at least the gateway's, less [`GATEWAY_COST_TOLERANCE`].
    Reconciled,
    /// Our price is more than [`GATEWAY_COST_TOLERANCE`] below the gateway's:
    /// we would charge under cost.
    UnderCharged,
    /// We could not price the call at all.
    Unpriced,
}

/// Log our price for a gateway call next to the cost the gateway reported,
/// with the drift; an error when ours is more than
/// [`GATEWAY_COST_TOLERANCE`] below theirs or when we could not price the
/// call. Billing never reads the gateway's figure.
pub fn reconcile_gateway_cost(model: &str, ours: Option<f64>, gateway: f64) -> GatewayCostCheck {
    let Some(ours) = ours else {
        tracing::error!(
            model,
            gateway_cost_usd = gateway,
            "gateway call left unpriced; gateway reported a cost"
        );
        return GatewayCostCheck::Unpriced;
    };
    let drift = if gateway > 0.0 {
        (ours - gateway) / gateway
    } else {
        0.0
    };
    if ours < gateway * (1.0 - GATEWAY_COST_TOLERANCE) {
        tracing::error!(
            model,
            our_cost_usd = ours,
            gateway_cost_usd = gateway,
            drift,
            "gateway charged more than our price for a call"
        );
        GatewayCostCheck::UnderCharged
    } else {
        tracing::info!(
            model,
            our_cost_usd = ours,
            gateway_cost_usd = gateway,
            drift,
            "gateway cost reconciled"
        );
        GatewayCostCheck::Reconciled
    }
}

/// The keys that have a price, shared by every usage service in a process,
/// so one startup load and one refresh loop serve every host's recorders.
#[derive(Debug, Default)]
pub struct PriceIndex {
    keys: RwLock<Arc<HashSet<String>>>,
}

static GLOBAL_PRICES: LazyLock<Arc<PriceIndex>> = LazyLock::new(Arc::default);

impl PriceIndex {
    /// The process-wide index every [`UsageServiceImpl::new`] reads.
    pub fn global() -> Arc<Self> {
        Arc::clone(&GLOBAL_PRICES)
    }

    /// Whether `price_key` has a price, looked up as pricing would read it.
    /// False when the index cannot be read.
    pub fn contains(&self, price_key: &str) -> bool {
        let key = price_index_key(price_key);
        self.keys.read().is_ok_and(|keys| keys.contains(&key))
    }

    /// Load the priced keys from `repo`. A failed load clears the index so
    /// model calls stop while pricing is unavailable.
    #[tracing::instrument(name = "ai_usage.load_prices", skip_all, err, fields(keys = tracing::field::Empty))]
    pub async fn load<Repo: UsageRepo>(&self, repo: &Repo) -> Result<usize> {
        let keys = match repo.priced_keys().await {
            Ok(keys) => keys,
            Err(error) => {
                if let Ok(mut current) = self.keys.write() {
                    *current = Arc::new(HashSet::new());
                }
                return Err(error);
            }
        };
        let count = keys.len();
        tracing::Span::current().record("keys", count);
        if let Ok(mut current) = self.keys.write() {
            *current = Arc::new(keys);
        }
        Ok(count)
    }

    /// Reload from `repo` now and then every [`PRICE_REFRESH_EVERY`] until
    /// `cancel` fires. Run it under the composition root's `TaskTracker`,
    /// after a startup load that fails startup on error.
    pub async fn run_refresh<Repo: UsageRepo>(&self, repo: Repo, cancel: CancellationToken) {
        loop {
            // Errors are logged by load's span; the index empties until a
            // successful refresh restores it.
            let _ = self.load(&repo).await;
            tokio::select! {
                () = cancel.cancelled() => return,
                () = tokio::time::sleep(PRICE_REFRESH_EVERY) => {}
            }
        }
    }
}

/// How often [`PriceIndex::run_refresh`] reloads prices.
pub const PRICE_REFRESH_EVERY: Duration = Duration::from_secs(60);

impl<Repo> UsageServiceImpl<Repo> {
    /// Construct the service with prospective quota counting disabled.
    pub fn new(repo: Repo) -> Self {
        Self {
            repo,
            enforcement: AiUsageEnforcement::Disabled,
            prices: PriceIndex::global(),
        }
    }

    /// Read `prices` instead of the process-wide index (tests).
    pub fn with_price_index(mut self, prices: Arc<PriceIndex>) -> Self {
        self.prices = prices;
        self
    }

    /// Set the policy used to count new usage toward user quotas.
    /// Existing rows and admin analytics are unaffected.
    pub fn with_enforcement(mut self, enforcement: AiUsageEnforcement) -> Self {
        self.enforcement = enforcement;
        self
    }

    /// Whether this recorder will persist the event as quota-counted usage.
    /// Settlement wrappers use the same policy as persistence, never a second flag.
    pub fn counts_usage(&self, event: &UsageEvent) -> bool {
        counts(self.enforcement, event)
    }
}

impl<Repo> UsageServiceImpl<Repo>
where
    Repo: UsageRepo + Clone,
{
    /// Resolve pricing and persist a single event. Separated out so [`record`]
    /// can run it on a background task.
    ///
    /// [`record`]: UsageRecorder::record
    #[tracing::instrument(name = "ai_usage.record", skip_all, err, fields(
        feature = %event.feature,
        model = %event.model,
        user_id = %event.user,
        usage = ?event.amount,
        usage.cost_usd = tracing::field::Empty,
        usage.priced = tracing::field::Empty,
    ))]
    async fn record_event(
        repo: &Repo,
        enforcement: AiUsageEnforcement,
        event: UsageEvent,
    ) -> Result<()> {
        let count_usage = counts(enforcement, &event);
        // Store and price by the bare api id; chat hands us `provider/model`.
        let model = normalize_model_id(&event.model).to_string();
        let mut cost = Usage {
            amount: event.amount,
            model: model.clone(),
            price: None,
            created_at: Utc::now(),
        };

        if let Some(pricing) = repo.get_pricing_for(&model, cost.amount).await? {
            cost.price = Price::compute(pricing, cost.amount);
            if cost.price.is_none() {
                tracing::error!(
                    ?pricing,
                    "ai usage left unpriced: the model has no rate for a dimension it used"
                );
            }
        }
        if let Some(gateway_cost) = event.gateway_cost_usd {
            let _ = reconcile_gateway_cost(
                &model,
                cost.price.map(|price| f64::from(price.total)),
                gateway_cost,
            );
        }
        let span = tracing::Span::current();
        span.record("usage.priced", cost.price.is_some());
        if let Some(price) = cost.price {
            span.record("usage.cost_usd", price.total);
            // Every priced call, unsampled, for the provider spend monitors in
            // infra/stacks/monitoring/monitors/ai-providers.ts: their log-based
            // metric sums `cost_usd` by `provider`. Keep the message and fields.
            tracing::info!(
                provider = model_provider(&event.model),
                model,
                cost_usd = price.total,
                "ai usage priced"
            );
        }

        let row = CompletionUsage {
            feature: event.feature,
            user: event.user,
            entity: event.entity,
            agent_api_key_id: event.agent_api_key_id,
            request: event.request,
            agent_session_id: event.agent_session_id,
            cost,
        };

        repo.insert_usage(&row, count_usage).await
    }

    /// Resolve pricing and persist `event`, returning once the row is written.
    ///
    /// [`UsageRecorder::record`] is the fire-and-forget form. Callers that
    /// need to act after the row exists (billing settlement) await this one.
    pub async fn record_now(&self, event: UsageEvent) -> Result<()> {
        Self::record_event(&self.repo, self.enforcement, event).await
    }

    /// Load this service's index (the process-wide one unless replaced).
    /// Hosts call [`crate::load_prices`] instead.
    pub async fn load_prices(&self) -> Result<usize> {
        self.prices.load(&self.repo).await
    }

    fn has_indexed_price(&self, price_key: &str) -> bool {
        self.prices.contains(price_key)
    }
}

impl<Repo> UsageRecorder for UsageServiceImpl<Repo>
where
    Repo: UsageRepo + Clone + 'static,
{
    fn has_price(&self, price_key: &str) -> bool {
        self.has_indexed_price(price_key)
    }

    fn record(&self, event: UsageEvent) {
        let repo = self.repo.clone();
        let enforcement = self.enforcement;
        // Recording must never fail or delay the originating call.
        tokio::spawn(tracing::Instrument::in_current_span(async move {
            if let Err(e) = Self::record_event(&repo, enforcement, event).await {
                tracing::error!(error = ?e, "failed to record ai usage");
            }
        }));
    }
}

impl<Repo> UsageService for UsageServiceImpl<Repo>
where
    Repo: UsageRepo + Clone + 'static,
{
    #[tracing::instrument(skip(self), err)]
    async fn get_usage(
        &self,
        actor: macro_user_id::user_id::MacroUserIdStr<'static>,
        params: UsageApiParams,
    ) -> Result<UsageSummary> {
        require_admin(&actor)?;
        let rows = self.repo.query_usage(&params).await?;
        Ok(summarize(rows))
    }

    #[tracing::instrument(skip(self), err)]
    async fn set_pricing(
        &self,
        actor: macro_user_id::user_id::MacroUserIdStr<'static>,
        model: String,
        pricing: ModelPricing,
    ) -> Result<()> {
        require_admin(&actor)?;
        let pricing = pricing.validate()?;
        self.repo.set_pricing(&model, pricing).await
    }
}

/// Group recorded completions by feature and roll up dollar totals.
fn summarize(rows: Vec<CompletionUsage>) -> UsageSummary {
    let mut by_feature: BTreeMap<AiFeature, Vec<CompletionUsage>> = BTreeMap::new();
    for row in rows {
        by_feature.entry(row.feature).or_default().push(row);
    }

    let mut entries = Vec::with_capacity(by_feature.len());
    let mut grand_total = 0.0_f32;
    for (feature, completions) in by_feature {
        let total: f32 = completions
            .iter()
            .filter_map(|c| c.cost.price.as_ref().map(|p| p.total))
            .sum();
        grand_total += total;
        entries.push(FeatureUsage {
            feature,
            entries: completions,
            total,
        });
    }

    UsageSummary {
        entries,
        total: grand_total,
    }
}

#[cfg(test)]
mod test;

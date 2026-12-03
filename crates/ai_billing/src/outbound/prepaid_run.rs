//! Financial admission and completion for bounded AI runs funded by
//! platform credits: each provider attempt reserves, persists and arms its
//! own bounded hold, and a closed run is settled once from the journal.

use std::sync::Arc;

use agent::{CloseFuture, FundedRuns, MeteringContext, ProviderSupport, WireProtocol};
use ai_usage::financial::{FinancialCapability, FinancialMode, ProviderModel, RunId};
use ai_usage::{FinancialUsage, FinancialUsageService, UsageContext};
use authentication_service_client::AuthServiceClient;
use sqlx::PgPool;

use super::PgPlatformFunding;

#[cfg(test)]
mod test;

/// Every funded profile's `input_token_ceiling`: nonzero marks it funded
/// (a refusal profile has zero). It never bounds a hold: a counted prompt
/// is held for its count, an uncounted one for its bytes (or a probed
/// window), so a hold is never short of what the prompt can bill.
pub const INPUT_TOKEN_CEILING: u64 = 200_000;
/// The most output a funded attempt may ask for, in tokens. Each attempt is
/// held for its output limit, and the transport clamps every funded request
/// to this (and to the model's own `max_output_tokens`), so it bounds the
/// hold: 32k halves a Haiku 4.5 attempt's hold against the model's 64k
/// default. One step's answer longer than this is cut off until the loop
/// learns to continue it.
pub const OUTPUT_TOKEN_CEILING: u64 = 32_000;

/// Claude models a funded run may call, by Anthropic id, with the id the
/// gateway records for each: direct calls meter as `anthropic/<id>`, calls
/// through OpenRouter as `openrouter/anthropic/<dotted id>`. Exactly the
/// models with published immutable rates.
///
/// Claude Haiku 5.5 is left out until rates carry its per-request tier (5x
/// above 100k prompt tokens): a single rate would hold and charge a long
/// prompt at the base price. Without a profile its attempts fail closed.
const FUNDED_CLAUDE: [(&str, &str); 5] = [
    ("claude-haiku-4-5", "anthropic/claude-haiku-4.5"),
    ("claude-sonnet-4-6", "anthropic/claude-sonnet-4.6"),
    ("claude-opus-4-8", "anthropic/claude-opus-4.8"),
    ("claude-sonnet-5-5", "anthropic/claude-sonnet-5.5"),
    ("claude-opus-5-5", "anthropic/claude-opus-5.5"),
];

/// Claude models funded only through Vercel, by Vercel id. With the Vercel
/// ids of [`FUNDED_CLAUDE`] these are the models whose prompt may be counted
/// on Vercel's `count_tokens`, which passes it to Anthropic; a Vercel Claude
/// model not listed keeps the byte bound.
const VERCEL_ONLY_CLAUDE: [&str; 7] = [
    "anthropic/claude-haiku-5.5",
    "anthropic/claude-opus-4.5",
    "anthropic/claude-opus-4.6",
    "anthropic/claude-opus-4.7",
    "anthropic/claude-opus-5",
    "anthropic/claude-sonnet-4.5",
    "anthropic/claude-sonnet-5",
];

/// Every Vercel model with a long price tier, with the prompt size at which
/// it starts: the tier guard. A funded call settles at one immutable base
/// rate, so an attempt held at or over its model's tier is refused
/// (`MeteringError::PastStandardPrice`). A test holds this table equal to
/// the catalog's seed rows plus the tiers set on production rows by
/// operator SQL; a tier added to the catalog must be added here first.
const VERCEL_LONG_TIERS: [(&str, u64); 18] = [
    ("alibaba/qwen3.5-plus", 256_000),
    ("alibaba/qwen3.6-plus", 255_999),
    ("alibaba/qwen3.7-plus", 255_999),
    ("anthropic/claude-haiku-5.5", 100_000),
    ("anthropic/claude-sonnet-4.5", 200_000),
    ("openai/gpt-5.4", 271_999),
    ("openai/gpt-5.4-pro", 271_999),
    ("openai/gpt-5.5-pro", 271_999),
    ("openai/gpt-6-luna", 272_000),
    ("openai/gpt-6.1-terra", 272_000),
    ("openai/gpt-6.2-sol", 272_000),
    ("spacexai/grok-4.20-non-reasoning-beta", 200_000),
    ("spacexai/grok-4.20-reasoning-beta", 200_000),
    ("spacexai/grok-4.3", 200_000),
    ("spacexai/grok-4.5", 200_000),
    ("spacexai/grok-4.6", 200_000),
    ("spacexai/grok-4.7", 200_000),
    ("spacexai/grok-build-0.1", 200_000),
];

/// The long tier of a Vercel model, from [`VERCEL_LONG_TIERS`].
fn vercel_long_tier(model: &str) -> Option<u64> {
    VERCEL_LONG_TIERS
        .iter()
        .find(|(tiered, _)| *tiered == model)
        .map(|(_, threshold)| *threshold)
}

/// The text-only Anthropic Messages wire profiles a funded attempt may use.
///
/// Through Vercel AI Gateway (`vercel/<Vercel id>`) any model is covered
/// ([`ProviderSupport::ANY_MODEL`]): which may run is the reviewed gateway
/// allowlist's call (`ai_gateway_catalog`, checked before sending), and each
/// is admitted only at its own published immutable rate
/// (`infra/amalgament/rates/vercel-*.json`), so both are data.
///
/// No funded prompt is refused for its size. One large by its bytes is
/// counted on Vercel's `count_tokens` and held for its count with a margin:
/// a listed Claude model's exact count x 1.02, any other model's estimate
/// x 1.30 (`agent::PromptCount`). One that cannot be counted is held for
/// its bytes, or the smaller of its bytes and its route's probed window
/// when the model passed its own window probe. Only a model with a long
/// price tier ([`VERCEL_LONG_TIERS`], or the route row's own tier) refuses
/// an attempt held at or over the tier, since it settles at one base rate.
pub fn funded_supports() -> Vec<ProviderSupport> {
    let profile = |provider: &str, model: &str| ProviderSupport {
        model: ProviderModel::new(provider, model).expect("reviewed model identity"),
        protocol: WireProtocol::Anthropic,
        input_token_ceiling: INPUT_TOKEN_CEILING,
        output_token_ceiling: OUTPUT_TOKEN_CEILING,
        // Vercel fronts many vendors on one Anthropic-shaped endpoint: an
        // all-zero usage block from it is unresolved, never a free call.
        zero_usage_is_missing: provider == "vercel",
        counted_on_gateway: false,
        long_tier_threshold: None,
    };
    let counted = FUNDED_CLAUDE
        .iter()
        .map(|(_, gateway)| *gateway)
        .chain(VERCEL_ONLY_CLAUDE)
        .map(|gateway| {
            let mut counted = profile("vercel", gateway);
            counted.counted_on_gateway = true;
            counted.long_tier_threshold = vercel_long_tier(gateway);
            counted
        });
    // Other vendors' models with a long tier: their estimate is held at the
    // estimate margin, and refused once held at or over the tier.
    let tiered = VERCEL_LONG_TIERS
        .iter()
        .filter(|(model, _)| !model.starts_with("anthropic/"))
        .map(|(model, threshold)| {
            let mut tiered = profile("vercel", model);
            tiered.long_tier_threshold = Some(*threshold);
            tiered
        });
    // Every other Vercel model has one price (a tier on its route row is
    // still guarded).
    let any_vercel = profile("vercel", ProviderSupport::ANY_MODEL);
    // The first covering profile wins. Keep the exact Vercel profiles ahead
    // of the all-model one, including when the model is picked directly.
    counted
        .chain(tiered)
        .chain(FUNDED_CLAUDE.iter().flat_map(|(direct, gateway)| {
            [("anthropic", *direct), ("openrouter", *gateway)]
                .into_iter()
                .map(|(provider, model)| profile(provider, model))
        }))
        .chain([any_vercel])
        .collect()
}

/// The largest prompt, in tokens, a funded call of `model` may send through
/// Vercel without being refused past its standard price, read from the same
/// profiles [`funded_supports`] installs: what an agent must keep its prompt
/// under. `None` for a model with one price, which is never refused for
/// size.
///
/// For a tiered model it is the largest count whose hold stays under the
/// tier: at the exact margin for a counted Claude model, the estimate
/// margin otherwise (`agent::PromptCount::largest_under`).
///
/// `model` is a catalog id (`anthropic/claude-haiku-5-5`), a Vercel id
/// (`anthropic/claude-haiku-5.5`), or either behind `vercel/`.
#[must_use]
pub fn funded_prompt_ceiling(model: &str) -> Option<u64> {
    let id = vercel_id(model.strip_prefix("vercel/").unwrap_or(model));
    let model = ProviderModel::new("vercel", &id).ok()?;
    let support = funded_supports()
        .into_iter()
        .find(|support| support.covers(&model, WireProtocol::Anthropic))?;
    if support.is_refusal() {
        return None;
    }
    let threshold = support.long_tier_threshold?;
    Some(agent::PromptCount::largest_under(
        threshold,
        support.counts_on_gateway(&model),
    ))
}

/// Vercel's id for a catalog id: a Claude model's trailing `-<major>-<minor>`
/// is written `-<major>.<minor>` (`anthropic/claude-haiku-5-5` becomes
/// `anthropic/claude-haiku-5.5`); every other id is Vercel's already.
fn vercel_id(model: &str) -> String {
    let Some(name) = model.strip_prefix("anthropic/") else {
        return model.to_owned();
    };
    let segments: Vec<&str> = name.split('-').collect();
    let is_version = |segment: &str| {
        !segment.is_empty() && segment.len() <= 2 && segment.bytes().all(|b| b.is_ascii_digit())
    };
    match segments.as_slice() {
        [head @ .., major, minor] if head.len() >= 2 && is_version(major) && is_version(minor) => {
            format!("anthropic/{}-{major}.{minor}", head.join("-"))
        }
        _ => model.to_owned(),
    }
}

/// The host owns the financial capability and the platform run marker together.
#[derive(Clone)]
pub struct PrepaidRun {
    usage: Arc<dyn FinancialUsage>,
    funding: Arc<PgPlatformFunding>,
}

impl PrepaidRun {
    /// Construct the durable journal, rate resolver, and funding adapter once.
    pub fn new(pool: PgPool, platform: Arc<AuthServiceClient>) -> Self {
        let journal = Arc::new(ai_usage::outbound::PgFinancialUsageRepo::new(pool.clone()));
        let funding = Arc::new(PgPlatformFunding::new(pool, platform));
        let usage: Arc<dyn FinancialUsage> = Arc::new(FinancialUsageService::new(
            journal.clone(),
            journal,
            funding.clone(),
        ));
        Self { usage, funding }
    }

    /// An activated scope for one run. Only [`funded_supports`] are served;
    /// the rate resolver separately requires an active immutable publication.
    pub fn context(&self, usage: UsageContext) -> MeteringContext {
        MeteringContext::new(
            FinancialMode::Activated,
            FinancialCapability::Available(self.usage.clone()),
            usage,
            funded_supports(),
        )
    }

    /// Marker read by the restartable platform settlement worker.
    pub async fn close(&self, run_id: RunId) -> ai_usage::financial::FinancialResult<()> {
        self.funding.close_run(run_id).await.map(|_| ())
    }
}

impl FundedRuns for PrepaidRun {
    fn begin(&self, usage: UsageContext) -> MeteringContext {
        self.context(usage)
    }

    fn close(&self, run_id: RunId) -> CloseFuture<'_> {
        Box::pin(PrepaidRun::close(self, run_id))
    }

    fn renew(&self, run_id: RunId) -> CloseFuture<'_> {
        Box::pin(async move { self.funding.renew_run(run_id).await })
    }

    fn is_closed(&self, run_id: RunId) -> agent::ClosedFuture<'_> {
        Box::pin(async move { self.funding.is_closed(run_id).await })
    }
}

/// Closing on drop covers task cancellation, stream timeout, and append failure.
/// A normal completion awaits close and disarms the fallback task.
pub struct CloseOnDrop {
    prepaid: PrepaidRun,
    run_id: RunId,
    closed: bool,
}

impl CloseOnDrop {
    /// Guard `run_id`, closing it on drop unless [`Self::close`] succeeded.
    pub fn new(prepaid: PrepaidRun, run_id: RunId) -> Self {
        Self {
            prepaid,
            run_id,
            closed: false,
        }
    }

    /// Close the run now.
    pub async fn close(&mut self) {
        match self.prepaid.close(self.run_id).await {
            Ok(()) => self.closed = true,
            Err(error) => {
                tracing::error!(?error, run_id = %self.run_id.as_uuid(), "failed to close prepaid AI run")
            }
        }
    }
}

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        if !self.closed {
            let prepaid = self.prepaid.clone();
            let run_id = self.run_id;
            tokio::spawn(async move {
                if let Err(error) = prepaid.close(run_id).await {
                    tracing::error!(?error, run_id = %run_id.as_uuid(), "failed to close dropped prepaid AI run");
                }
            });
        }
    }
}

//! Cost model types and the ports the crate is built around.

use chrono::{DateTime, Utc};
use macro_user_id::user_id::MacroUserIdStr;
use macro_uuid::Uuid;
use serde::{Deserialize, Serialize};
use std::pin::Pin;
use std::sync::LazyLock;
use thiserror::Error;
use utoipa::ToSchema;

use super::financial::{
    AuthorizedInvocation, BeginInvocation, FinalizeInvocation, FinancialResult,
    FundingAuthorization, FundingHandoff, InvocationId, InvocationRecord, PendingInvocations,
    ProviderModel, RateSnapshot, Recorded,
};

/// The reserved system user recorded for completions with no originating
/// end-user (background tasks, internal summarization, …).
///
/// Building a [`MacroUserIdStr`] parses the id at runtime (there is no
/// `const fn` constructor), so this is a `LazyLock` rather than a literal
/// `const`. Deref yields a `&'static MacroUserIdStr`; clone it when an owned
/// value is needed.
pub static SYSTEM_USER_ID: LazyLock<MacroUserIdStr<'static>> = LazyLock::new(|| {
    MacroUserIdStr::try_from("macro|ai-system@macro.com".to_string())
        .expect("system user id is valid")
});

/// Everything we use AI for. The wire / DB form of each variant is its
/// `snake_case` name.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    ToSchema,
    strum::Display,
    strum::EnumString,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum AiFeature {
    /// Interactive chat.
    Chat,
    /// User memory generation.
    Memory,
    /// Scheduled actions / automations.
    Automation,
    /// The dynamic (structured) completions API.
    DynamicCompletionsApi,
    /// Automatic chat renaming.
    ChatRename,
    /// Call recording summarization.
    CallSummary,
    /// Channel bots.
    ChannelBot,
    /// Retired AI projection materialization; kept so historical usage rows
    /// still parse.
    AiProjection,
    /// In-document AI editing (the ai-editing-worker).
    AiEditing,
    /// Import pipeline agent sessions (connector gathers + Notion imports).
    Import,
    /// In-process ACP agent sessions (the in-memory harness).
    AgentSession,
    /// Choosing the repository an agent session's first prompt belongs to.
    AgentRepositoryChoice,
    /// Choosing Chat or Code for a prompt sent from the agent composer's Auto mode.
    AgentModeChoice,
    /// The live one-line status summarizing a running agent session's tool calls.
    AgentActivitySummary,
    /// User-confirmed audio transcription.
    Dictation,
    /// Image generation and editing.
    ImageGeneration,
    /// Classifying signal email threads for the Focus view.
    EmailFocus,
    /// Web search and page fetches for agents and the SDK.
    WebSearch,
    /// An agent session its opener made non-billable: background work the
    /// user didn't ask for turn by turn. Recorded, never billed.
    NonBillableAgentSession,
    /// Judging whether a new task duplicates an existing one.
    TaskDedup,
    /// Choosing which SDK documentation to load into a code-mode agent turn
    /// (one Jev decision per entity). Platform overhead.
    AgentDocumentationSelection,
    /// Choosing which skills apply to an agent turn (Jev decisions).
    /// Platform overhead.
    SkillSelection,
    /// Choosing the model an Auto-model agent turn runs on (Jev decisions).
    /// Platform overhead.
    AutoModelChoice,
    /// The privacy review (Jev yes/no) of a piece of memory before it is
    /// saved: an explicit edit, a team memory line, or a generated summary.
    /// Platform overhead.
    MemoryPrivacyReview,
}

/// The prefix of a model routed through OpenRouter's catalog:
/// `openrouter/<OpenRouter model id>`, e.g. `openrouter/openai/gpt-5.6`.
pub const OPENROUTER_MODEL_PREFIX: &str = "openrouter/";

/// The OpenRouter catalog id inside an [`OPENROUTER_MODEL_PREFIX`] model id,
/// ignoring surrounding whitespace and the prefix's case, so a variant
/// spelling can never fall through to bare-name pricing.
pub fn openrouter_catalog_id(model: &str) -> Option<&str> {
    let model = model.trim();
    let prefix = model.get(..OPENROUTER_MODEL_PREFIX.len())?;
    prefix
        .eq_ignore_ascii_case(OPENROUTER_MODEL_PREFIX)
        .then(|| &model[OPENROUTER_MODEL_PREFIX.len()..])
}

/// The prefix of a model sent through Vercel AI Gateway:
/// `vercel/<Vercel model id>`, e.g. `vercel/anthropic/claude-haiku-4.5`.
pub const VERCEL_MODEL_PREFIX: &str = "vercel/";

/// The Vercel model id inside a [`VERCEL_MODEL_PREFIX`] model id, ignoring
/// surrounding whitespace and the prefix's case. Such ids are priced only
/// from `ai_gateway_catalog` (gateway `vercel`), by the whole id: never from
/// a bare-name `ai_pricing` row and never at a default rate.
pub fn vercel_catalog_id(model: &str) -> Option<&str> {
    let model = model.trim();
    let prefix = model.get(..VERCEL_MODEL_PREFIX.len())?;
    prefix
        .eq_ignore_ascii_case(VERCEL_MODEL_PREFIX)
        .then(|| &model[VERCEL_MODEL_PREFIX.len()..])
}

/// Strip a provider prefix from a routing id, yielding the bare model api id
/// that [`ai_pricing`](UsageRepo::get_pricing) is keyed on.
///
/// Chat routes models as `provider/model` (`anthropic/claude-opus-5`) while
/// one-shot callers pass the bare id. Pricing and stored usage always use the
/// bare form so a price resolves either way.
///
/// An [`OPENROUTER_MODEL_PREFIX`] id is kept whole: it is priced only from the
/// OpenRouter catalog by its full id. Stripping it would price
/// `openrouter/openai/gpt-5.6` from the direct `gpt-5.6` row, or from another
/// vendor's model that shares the bare name, and skip OpenRouter's fee.
///
/// A [`VERCEL_MODEL_PREFIX`] id is kept whole for the same reason: it is
/// priced only from the gateway catalog by its full id.
pub fn normalize_model_id(model: &str) -> &str {
    if openrouter_catalog_id(model).is_some() || vercel_catalog_id(model).is_some() {
        return model.trim();
    }
    match model.rsplit_once('/') {
        Some((_, bare)) if !bare.is_empty() => bare,
        _ => model,
    }
}

/// The provider segment of a routing id (`fireworks` in `fireworks/kimi-k3`),
/// or `None` for a bare id, whose provider the caller did not say.
pub fn model_provider(model: &str) -> Option<&str> {
    match model.split_once('/') {
        Some((provider, bare)) if !provider.is_empty() && !bare.is_empty() => Some(provider),
        _ => None,
    }
}

/// The billable quantity for one AI invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageAmount {
    /// Token-based inference. The dimensions are disjoint: a token counted in
    /// one is never counted in another, whatever the provider's own reporting.
    Tokens {
        /// Input tokens neither read from nor written to a prompt cache.
        input: u64,
        /// Tokens generated in the output, including reasoning.
        output: u64,
        /// Input tokens read from a prompt cache.
        cache_read: u64,
        /// Input tokens written to a prompt cache.
        cache_write: u64,
    },
    /// Duration-based audio inference.
    Audio {
        /// Provider-reported duration of the audio.
        duration: std::time::Duration,
    },
    /// Credits a vendor billed for a request (e.g. Tavily search/extract credits).
    ProviderCredits {
        /// Vendor-reported credits consumed.
        credits: u64,
    },
}

/// Rates for a model's billing unit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ModelPricing {
    /// Prices per million tokens (USD), one per [`UsageAmount::Tokens`] dimension.
    Tokens {
        /// Uncached input token rate.
        input: f32,
        /// Output token rate.
        output: f32,
        /// Cache read rate, or `None` when the model has no published one.
        cache_read: Option<f32>,
        /// Cache write rate, or `None` when the model has no published one.
        cache_write: Option<f32>,
    },
    /// Price per minute of audio (USD).
    Audio {
        /// Audio minute rate.
        per_minute: f32,
    },
    /// Price per vendor credit (USD).
    ProviderCredits {
        /// Credit rate.
        per_credit: f32,
    },
}

impl ModelPricing {
    /// Reject invalid prices before changing stored pricing or usage totals.
    pub fn validate(self) -> Result<Self> {
        let valid = |rate: f32| rate.is_finite() && rate >= 0.0;
        let is_valid = match self {
            Self::Tokens {
                input,
                output,
                cache_read,
                cache_write,
            } => {
                valid(input)
                    && valid(output)
                    && cache_read.is_none_or(valid)
                    && cache_write.is_none_or(valid)
            }
            Self::Audio { per_minute } => valid(per_minute),
            Self::ProviderCredits { per_credit } => valid(per_credit),
        };
        if is_valid {
            Ok(self)
        } else {
            Err(UsageError::InvalidPricing)
        }
    }
}

/// A model's rates with an optional long-context tier.
///
/// Some models bill a whole request at higher rates once its prompt passes a
/// threshold (Claude Haiku 5.5 above 100k tokens). The tier is chosen per
/// request, from that request's own token counts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TieredPricing {
    /// Rates for a request at or under the threshold, or for every request
    /// when there is no long tier.
    pub base: ModelPricing,
    /// The long tier, when the model has one.
    pub long: Option<LongTier>,
}

/// Rates that apply to a request whose prompt is over `threshold_tokens`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LongTier {
    /// Prompt size (uncached input plus cache reads plus cache writes) above
    /// which `pricing` applies to the whole request.
    pub threshold_tokens: u64,
    /// The long-context rates.
    pub pricing: ModelPricing,
}

impl TieredPricing {
    /// Rates with no long tier.
    pub fn flat(base: ModelPricing) -> Self {
        Self { base, long: None }
    }

    /// The rates that apply to one request. The prompt counts every input
    /// dimension, cached or not; output never selects the tier.
    pub fn for_amount(&self, amount: UsageAmount) -> ModelPricing {
        match (self.long, amount) {
            (
                Some(long),
                UsageAmount::Tokens {
                    input,
                    cache_read,
                    cache_write,
                    ..
                },
            ) if input.saturating_add(cache_read).saturating_add(cache_write)
                > long.threshold_tokens =>
            {
                long.pricing
            }
            _ => self.base,
        }
    }
}

/// Resolved price for one AI call, including the rates applied at record time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Price {
    /// Rates matching the usage's billing unit.
    pub pricing: ModelPricing,
    /// Total cost (USD).
    pub total: f32,
}

impl Price {
    /// Compute cost only when the rate and usage use the same billing unit and
    /// every dimension with usage has a rate.
    pub fn compute(pricing: ModelPricing, amount: UsageAmount) -> Option<Self> {
        let total = match (pricing, amount) {
            (
                ModelPricing::Tokens {
                    input,
                    output,
                    cache_read,
                    cache_write,
                },
                UsageAmount::Tokens {
                    input: input_tokens,
                    output: output_tokens,
                    cache_read: cache_read_tokens,
                    cache_write: cache_write_tokens,
                },
            ) => {
                per_million(input_tokens, Some(input))?
                    + per_million(output_tokens, Some(output))?
                    + per_million(cache_read_tokens, cache_read)?
                    + per_million(cache_write_tokens, cache_write)?
            }
            (ModelPricing::Audio { per_minute }, UsageAmount::Audio { duration }) => {
                duration.as_secs_f64() / 60.0 * f64::from(per_minute)
            }
            (
                ModelPricing::ProviderCredits { per_credit },
                UsageAmount::ProviderCredits { credits },
            ) => credits as f64 * f64::from(per_credit),
            _ => return None,
        };
        Some(Self {
            pricing,
            total: total as f32,
        })
    }
}

/// The cost of `tokens` at a per-million `rate`. A dimension with tokens but no
/// rate cannot be priced; one with no tokens needs no rate.
fn per_million(tokens: u64, rate: Option<f32>) -> Option<f64> {
    match (tokens, rate) {
        (0, _) => Some(0.0),
        (tokens, Some(rate)) => Some(tokens as f64 / 1_000_000.0 * f64::from(rate)),
        (_, None) => None,
    }
}

/// The measured usage and resolved cost of a single AI call.
#[derive(Debug, Clone)]
pub struct Usage {
    /// The invocation's billable quantity.
    pub amount: UsageAmount,
    /// The model api id (e.g. `claude-opus-4-8`).
    pub model: String,
    /// Resolved price, or `None` when compatible pricing was unavailable.
    pub price: Option<Price>,
    /// When the call was recorded.
    pub created_at: DateTime<Utc>,
}

/// A recorded completion: who, what feature, optional entity, and the cost.
#[derive(Debug, Clone)]
pub struct CompletionUsage {
    /// The feature that performed the completion.
    pub feature: AiFeature,
    /// The user the completion was performed for (the [system user](SYSTEM_USER_ID)
    /// for background work).
    pub user: MacroUserIdStr<'static>,
    /// The entity the completion related to, if any.
    pub entity: Option<Uuid>,
    /// The agent's own API key that paid for the completion, if Macro
    /// did not. Such usage is recorded but never counted toward a quota.
    pub agent_api_key_id: Option<Uuid>,
    /// The user request (one chat message) the completion served, if any.
    pub request: Option<Uuid>,
    /// The agent session whose work made the completion, if any.
    pub agent_session_id: Option<Uuid>,
    /// Token/audio/credit usage and cost.
    pub cost: Usage,
}

/// Usage for a single feature, with its rolled-up dollar total.
#[derive(Debug, Clone)]
pub struct FeatureUsage {
    /// The feature.
    pub feature: AiFeature,
    /// The individual completions recorded for this feature.
    pub entries: Vec<CompletionUsage>,
    /// Total cost across `entries` (USD).
    pub total: f32,
}

/// The result of a usage query: per-feature breakdown plus a grand total.
#[derive(Debug, Clone)]
pub struct UsageSummary {
    /// Per-feature usage.
    pub entries: Vec<FeatureUsage>,
    /// Grand total cost across all features (USD).
    pub total: f32,
}

/// Parameters for [`UsageService::get_usage`].
#[derive(Debug, Clone, Default)]
pub struct UsageApiParams {
    /// Inclusive lower bound on `created_at`.
    pub from: Option<DateTime<Utc>>,
    /// Exclusive upper bound on `created_at`.
    pub until: Option<DateTime<Utc>>,
    /// If empty, include all users.
    pub include_users: Vec<MacroUserIdStr<'static>>,
    /// If empty, include all features.
    pub features: Vec<AiFeature>,
}

/// A usage event handed to a [`UsageRecorder`] by an AI caller. The recorder
/// resolves pricing and persists it; callers never see the cost.
#[derive(Debug, Clone)]
pub struct UsageEvent {
    /// The feature that performed the completion.
    pub feature: AiFeature,
    /// The user the completion was performed for.
    pub user: MacroUserIdStr<'static>,
    /// The entity the completion related to, if any.
    pub entity: Option<Uuid>,
    /// The model api id.
    pub model: String,
    /// The invocation's billable quantity.
    pub amount: UsageAmount,
    /// The agent's own API key that paid for the completion, if any.
    pub agent_api_key_id: Option<Uuid>,
    /// The user request (one chat message) the completion served, if any.
    pub request: Option<Uuid>,
    /// The cost a gateway reported for this call (Vercel's
    /// `provider_metadata.gateway.cost`), in USD. Logged against the cost
    /// priced here for reconciliation; never billed from.
    pub gateway_cost_usd: Option<f64>,
    /// The agent session whose work made the completion, if any.
    pub agent_session_id: Option<Uuid>,
}

impl UsageEvent {
    /// This event with the cost the gateway reported for it, if any.
    pub fn with_gateway_cost(mut self, gateway_cost_usd: Option<f64>) -> Self {
        self.gateway_cost_usd = gateway_cost_usd;
        self
    }
}

/// Namespace of [`UsageContext::with_job_run`] ids.
const JOB_RUN_NAMESPACE: Uuid = Uuid::from_u128(0x0b1e_c7a1_5e0f_4c1a_9f2b_6d0a_7e3c_4b51);

/// The constant attributes of a logical completion (everything except the model
/// and measured usage, which are only known once the invocation runs).
///
/// Threaded into agent functions so each call site declares which feature it is
/// and who it is for.
#[derive(Debug, Clone)]
pub struct UsageContext {
    /// The feature performing the completion.
    pub feature: AiFeature,
    /// The user the completion is for.
    pub user: MacroUserIdStr<'static>,
    /// The entity the completion relates to, if any.
    pub entity: Option<Uuid>,
    /// The agent's own API key the completion runs on, when Macro is
    /// not paying for it.
    pub agent_api_key_id: Option<Uuid>,
    /// The user request (one chat message) the completion served, if any.
    pub request: Option<Uuid>,
    /// The agent session whose work the completion is part of: its turns,
    /// the tools they call, and its titles.
    pub agent_session_id: Option<Uuid>,
    /// The session turn (the action that opened it) the completion served,
    /// when the caller knows it: a runtime's model requests through the
    /// metered proxy, several per turn. Attribution only: it reaches the
    /// generation analytics and logs, never the funded run id (that is
    /// [`Self::request`], and one turn's requests are separate runs), and
    /// the ledger has no column for it.
    pub agent_turn_id: Option<Uuid>,
}

impl UsageContext {
    /// A context for a user-attributed completion.
    pub fn new(feature: AiFeature, user: MacroUserIdStr<'static>) -> Self {
        Self {
            feature,
            user,
            entity: None,
            agent_api_key_id: None,
            request: None,
            agent_session_id: None,
            agent_turn_id: None,
        }
    }

    /// A context for background/internal work with no originating end-user.
    pub fn system(feature: AiFeature) -> Self {
        Self {
            feature,
            user: SYSTEM_USER_ID.clone(),
            entity: None,
            agent_api_key_id: None,
            request: None,
            agent_session_id: None,
            agent_turn_id: None,
        }
    }

    /// Set the related entity.
    pub fn with_entity(mut self, entity: Option<Uuid>) -> Self {
        self.entity = entity;
        self
    }

    /// Set the user request (one chat message) the completion serves, so a
    /// rate card can price per message.
    pub fn with_request(mut self, request: Option<Uuid>) -> Self {
        self.request = request;
        self
    }

    /// Name the background job this work belongs to, so its funded run id is
    /// stable: a retry of the same job (`job` plus its `key`, such as a call
    /// id) reuses the run and its holds instead of opening a new one whose
    /// abandoned attempts would each be charged their maximum.
    pub fn with_job_run(self, job: &str, key: &[u8]) -> Self {
        let mut name = Vec::with_capacity(job.len() + 1 + key.len());
        name.extend_from_slice(job.as_bytes());
        name.push(b':');
        name.extend_from_slice(key);
        self.with_request(Some(Uuid::new_v5(&JOB_RUN_NAMESPACE, &name)))
    }

    /// Set the agent session the completion is part of.
    pub fn with_agent_session(mut self, agent_session_id: Option<Uuid>) -> Self {
        self.agent_session_id = agent_session_id;
        self
    }

    /// Set the session turn the completion served. See
    /// [`Self::agent_turn_id`]: attribution only, never the run.
    pub fn with_agent_turn(mut self, agent_turn_id: Option<Uuid>) -> Self {
        self.agent_turn_id = agent_turn_id;
        self
    }

    /// Attribute the completion to an agent's own API key. Only for calls
    /// that actually authenticate with that key: the usage is not counted
    /// toward the user's Macro allowance.
    pub fn with_agent_api_key(mut self, agent_api_key_id: Uuid) -> Self {
        self.agent_api_key_id = Some(agent_api_key_id);
        self
    }

    /// Build a [`UsageEvent`] from this context plus a completion's model and
    /// measured usage. Token callers normalize their provider's counters into
    /// disjoint [`UsageAmount::Tokens`] dimensions first.
    pub fn into_event(self, model: String, amount: UsageAmount) -> UsageEvent {
        UsageEvent {
            feature: self.feature,
            user: self.user,
            entity: self.entity,
            model,
            amount,
            agent_api_key_id: self.agent_api_key_id,
            request: self.request,
            gateway_cost_usd: None,
            agent_session_id: self.agent_session_id,
        }
    }

    /// Build a duration-based event without representing audio as tokens.
    pub fn into_audio_event(self, model: String, duration: std::time::Duration) -> UsageEvent {
        UsageEvent {
            feature: self.feature,
            user: self.user,
            entity: self.entity,
            model,
            amount: UsageAmount::Audio { duration },
            agent_api_key_id: self.agent_api_key_id,
            request: self.request,
            gateway_cost_usd: None,
            agent_session_id: self.agent_session_id,
        }
    }

    /// Build a credit-based event for a vendor that bills in its own credits.
    pub fn into_provider_credits_event(self, model: String, credits: u64) -> UsageEvent {
        UsageEvent {
            feature: self.feature,
            user: self.user,
            entity: self.entity,
            model,
            amount: UsageAmount::ProviderCredits { credits },
            agent_api_key_id: self.agent_api_key_id,
            request: self.request,
            gateway_cost_usd: None,
            agent_session_id: self.agent_session_id,
        }
    }
}

/// Errors raised by the cost crate.
#[derive(Debug, Error)]
pub enum UsageError {
    /// The actor cannot administer AI usage or pricing.
    #[error("admin access required")]
    Forbidden,
    /// A rate was negative or non-finite.
    #[error("prices must be finite and non-negative")]
    InvalidPricing,
    /// A database error.
    #[error("database error: {0}")]
    Db(rootcause::Report),
    /// Any other error.
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

/// Convenience result alias for the crate.
pub type Result<T> = std::result::Result<T, UsageError>;

/// Outbound storage port.
pub trait UsageRepo: Send + Sync + 'static {
    /// Persist a completion row with its domain-computed quota counting decision.
    fn insert_usage(
        &self,
        usage: &CompletionUsage,
        count_usage: bool,
    ) -> impl Future<Output = Result<()>> + Send;

    /// Fetch the current rate for a model's billing unit, if any.
    fn get_pricing(&self, model: &str)
    -> impl Future<Output = Result<Option<ModelPricing>>> + Send;

    /// Every key with a price, in [`price_index_key`] form: direct models,
    /// `openrouter/` catalog models and `vercel/` gateway catalog models. The default has none, so a repo that
    /// does not answer prices nothing.
    fn priced_keys(
        &self,
    ) -> impl Future<Output = Result<std::collections::HashSet<String>>> + Send {
        async { Ok(std::collections::HashSet::new()) }
    }

    /// The rates that apply to one call of `model` using `amount`: its long
    /// tier when the call's prompt is over the threshold, the OpenRouter
    /// catalog for an [`OPENROUTER_MODEL_PREFIX`] id, and the gateway catalog
    /// for a [`VERCEL_MODEL_PREFIX`] id. Recording uses this,
    /// not [`get_pricing`](Self::get_pricing). The default has no tiers.
    fn get_pricing_for(
        &self,
        model: &str,
        amount: UsageAmount,
    ) -> impl Future<Output = Result<Option<ModelPricing>>> + Send {
        let _ = amount;
        self.get_pricing(model)
    }

    /// Upsert the pricing for a model and recompute the `total` of every
    /// existing `ai_usage` row for that model, preserving its `count_usage` decision.
    fn set_pricing(
        &self,
        model: &str,
        pricing: ModelPricing,
    ) -> impl Future<Output = Result<()>> + Send;

    /// Query recorded completions matching `params`.
    fn query_usage(
        &self,
        params: &UsageApiParams,
    ) -> impl Future<Output = Result<Vec<CompletionUsage>>> + Send;
}

/// The analytics recording port used by the agent crate. Recording is best-effort:
/// a failure must never propagate into the originating call, so the method is
/// infallible and fire-and-forget. This is NOT financial admission or evidence;
/// activated traffic also requires the separate [`FinancialUsage`] capability.
pub trait UsageRecorder: Send + Sync {
    /// Optional observational capability. Producers must explicitly scope each
    /// operation and await per-attempt evidence; aggregate `record` is not coverage.
    fn tracking(&self) -> Option<std::sync::Arc<dyn super::tracking::UsageTracking>> {
        None
    }

    /// Record one completion round-trip.
    fn record(&self, event: UsageEvent);

    /// Whether `price_key` (exactly what [`record`](Self::record) would be
    /// given: a bare id, `:fast`, `:long`, or a whole `openrouter/` id) has a
    /// price. Synchronous and never a database call: answered from a cached
    /// index. Metering refuses a billable call before sending when this is
    /// false, so the default is false: a recorder that does not answer fails
    /// closed.
    fn has_price(&self, price_key: &str) -> bool {
        let _ = price_key;
        false
    }
}

/// The key [`UsageRecorder::has_price`] looks up: what pricing would read.
/// An `openrouter/` or `vercel/` id keeps its full catalog id, lowercased
/// (catalog lookups ignore case); any other id is its bare api id.
pub fn price_index_key(price_key: &str) -> String {
    if let Some(catalog_id) = openrouter_catalog_id(price_key) {
        return format!(
            "{OPENROUTER_MODEL_PREFIX}{}",
            catalog_id.to_ascii_lowercase()
        );
    }
    if let Some(catalog_id) = vercel_catalog_id(price_key) {
        return format!("{VERCEL_MODEL_PREFIX}{}", catalog_id.to_ascii_lowercase());
    }
    normalize_model_id(price_key).to_owned()
}

/// A [`UsageRecorder`] that drops every event. Used at call sites that cannot
/// (or should not) record, mirroring the `NoOp*` adapters used elsewhere.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoOpUsageRecorder;

impl UsageRecorder for NoOpUsageRecorder {
    fn record(&self, _event: UsageEvent) {}

    /// Fails closed like any recorder: production hosts replace this
    /// default before billable AI runs, so a host that forgets to is
    /// refused rather than running unrecorded.
    fn has_price(&self, _price_key: &str) -> bool {
        false
    }
}

/// Boxed, awaited financial operation. Explicit boxing keeps financial capabilities
/// object-safe without changing the existing `Arc<dyn UsageRecorder>` plumbing.
pub type FinancialFuture<'a, T> = Pin<Box<dyn Future<Output = FinancialResult<T>> + Send + 'a>>;

/// Owning-domain financial rate port. Implementations resolve immutable snapshots
/// by actual provider AND model at occurrence time, before funding authorization.
/// Unknown/unsupported rates fail closed; [`UsageRepo::get_pricing`] and mutable
/// bare-model analytics prices must never implement this contract as a fallback.
pub trait FinancialRateResolver: Send + Sync {
    /// Resolve a version once and pin it for the invocation's entire lifetime.
    /// An existing invocation replay uses its recorded snapshot, not a fresh lookup.
    fn resolve(
        &self,
        model: ProviderModel,
        occurred_at: DateTime<Utc>,
    ) -> FinancialFuture<'_, RateSnapshot>;
}

/// Capability implemented by the funding owner and injected at composition roots.
/// `ai_usage` neither imports billing adapters nor depends on `ai_billing`.
pub trait InvocationFunding: Send + Sync {
    /// Durably authorize bounded execution against the resolved immutable rate.
    /// Serialize shared funding, capture policy/payer/period/settings and reserve
    /// capacity before returning. Denial is an error, never a zero-budget approval.
    /// Replay is keyed by invocation ID: identical requests return the original
    /// authorization, even after settings change; conflicting requests fail visibly.
    fn authorize(
        &self,
        request: BeginInvocation,
        rate: RateSnapshot,
    ) -> FinancialFuture<'_, FundingAuthorization>;

    /// Idempotently reconcile evidence with its captured authorization. Return
    /// `Deferred` when this journal must retain the recovery handoff until a
    /// later message settlement; return `Acknowledged` only after durable handoff.
    /// Missing/unpriced evidence stays unresolved. Unavoidable usage beyond authorized
    /// funding must not become unauthorized customer debt. Never reauthorize history
    /// from the current toggle or consume both prepaid and postpaid for the same amount.
    fn finalize(&self, invocation: InvocationRecord) -> FinancialFuture<'_, FundingHandoff>;
}

/// Awaited financial lifecycle, separate from best-effort analytics. Implementations
/// persist begin before execution, resolve immutable rates before asking the injected
/// funding capability for authorization, and make the cross-domain handoff replayable.
/// These are trusted service ports, not unauthenticated customer query endpoints.
pub trait FinancialUsage: Send + Sync {
    /// Return only after begin, pinned rates and funding authorization are durable.
    /// Only an inserted admission permits a new provider attempt. A replay may follow
    /// lost acknowledgement after execution and must not execute the provider again.
    /// Errors (including unavailable rates/capabilities) never permit billable execution.
    fn begin(
        &self,
        request: BeginInvocation,
    ) -> FinancialFuture<'_, Recorded<AuthorizedInvocation>>;

    /// Persist evidence regardless of provider success/failure/cancellation. Identical
    /// replays acknowledge the original result; changed evidence raises a replay conflict.
    /// Acknowledgement guarantees durable evidence and discoverable funding handoff;
    /// implementations must not lose work between the usage and funding domains.
    fn finalize(
        &self,
        evidence: FinalizeInvocation,
    ) -> FinancialFuture<'_, Recorded<InvocationRecord>>;

    /// Query the original admission and evidence. Unknown identity is `None`, not zero usage.
    fn get(&self, invocation_id: InvocationId) -> FinancialFuture<'_, Option<InvocationRecord>>;

    /// Discover interrupted, unpriced and unresolved work for restart-safe reconciliation.
    fn pending(&self, query: PendingInvocations) -> FinancialFuture<'_, Vec<InvocationRecord>>;
}

/// The admin-facing query / pricing port, implemented by the domain service and
/// consumed by the inbound axum router.
pub trait UsageService: Send + Sync + 'static {
    /// Summarize recorded usage matching `params`.
    fn get_usage(
        &self,
        actor: MacroUserIdStr<'static>,
        params: UsageApiParams,
    ) -> impl Future<Output = Result<UsageSummary>> + Send;

    /// Set the pricing for a model and recompute all of its recorded rows.
    fn set_pricing(
        &self,
        actor: MacroUserIdStr<'static>,
        model: String,
        pricing: ModelPricing,
    ) -> impl Future<Output = Result<()>> + Send;
}

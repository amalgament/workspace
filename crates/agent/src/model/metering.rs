//! Per-operation tracking/financial context, separate from GenAI telemetry and analytics.
//!
//! Public completion/session entry points bridge observational recorder injection
//! into a scope. Activated financial mode must instead be selected explicitly from
//! trusted policy facts. Raw unscoped HTTP calls retain legacy behavior and are NOT
//! covered producers. Spawned tasks must explicitly carry the scope.

mod per_call;
mod warm;

use super::ModelSpeed;
use super::gateway::is_gateway_metered;
use super::generation_analytics::{GenerationRecord, observe_generation};
use super::prompt_count::LocalCount;
use per_call::PerCallUsage;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ai_usage::financial::{
    BeginInvocation, ExclusionReason, FinalizeInvocation, FinancialCapability, FinancialError,
    FinancialMode, InvocationId, ProviderModel, ProviderOutcome, ProviderRequestId, RunId,
    TrustedTokenUsage, UnresolvedReason, UsageEvidence, WriteDisposition,
};
use ai_usage::{FinancialUsage, TrackedInvocation, UsageContext, UsageRecorder, UsageTracking};
use chrono::Utc;
use serde_json::Value;

#[cfg(test)]
mod test;

tokio::task_local! {
    static REQUEST: MeteringContext;
}

/// Provider wire semantics, not the provider's commercial identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireProtocol {
    /// Native Anthropic Messages.
    Anthropic,
    /// OpenAI Responses.
    Responses,
    /// A reviewed OpenAI-compatible Chat Completions provider.
    ChatCompletions,
    /// Native Gemini GenerateContent.
    Gemini,
}

/// A host-reviewed activation gate for one exact provider/API model.
///
/// Do not populate this from user input or analytics pricing. The host must verify
/// token-only pricing, usage semantics (including omitted optional counters), and
/// the provider-enforced input/context ceiling. Multimodal pricing, server tools,
/// cache TTL variants and unbounded execution require separate review. No built-in
/// profiles are enabled by this crate; missing support fails before network I/O.
#[derive(Debug, Clone)]
pub struct ProviderSupport {
    /// Exact wire model, including account prefixes for compatible providers.
    pub model: ProviderModel,
    /// Verified wire protocol.
    pub protocol: WireProtocol,
    /// Nonzero for a funded profile; zero (with a zero output ceiling)
    /// marks a refusal profile ([`Self::refuse`]). Never bounds a hold.
    pub input_token_ceiling: u64,
    /// Maximum generated tokens, enforced on the outgoing request.
    pub output_token_ceiling: u64,
    /// Some compatible endpoints report an all-zero sentinel rather than usage.
    pub zero_usage_is_missing: bool,
    /// For a gateway model: whether the gateway's own `count_tokens` answer,
    /// when it says it is exact, is held at the exact margin
    /// ([`PromptCount::exact`]). Only for a model whose gateway count was
    /// checked against what the gateway bills (Claude through Vercel); any
    /// other count is held as an estimate.
    pub counted_on_gateway: bool,
    /// The prompt size at which the model's long price tier starts, when it
    /// has one. A funded call settles at one base rate, so an attempt held
    /// at or over it is refused ([`MeteringError::PastStandardPrice`]).
    pub long_tier_threshold: Option<u64>,
}

/// A model's reviewed size limits, read with its gateway route from one
/// catalog row (never fetched live).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelLimits {
    /// The largest prompt the model's provider accepts, in tokens. The
    /// provider refuses a larger one, so it bounds what a call can bill.
    pub context_window: u64,
    /// The most output the model's provider generates, in tokens. The wire
    /// `max_tokens` is clamped to it.
    pub max_output: u64,
    /// The prompt size above which the model's long price tier applies, from
    /// the same catalog row. A funded attempt settles at one base rate, so a
    /// prompt held at or over this is refused, whatever the profile.
    pub long_tier_threshold: Option<u64>,
    /// The window from the model's own passing window probes, at or above
    /// the provider's real limit, when the model passed on every slug the
    /// route pins. An uncounted prompt is held for the larger of this and
    /// [`Self::context_window`]; without it, for its bytes.
    pub held_window: Option<u64>,
}

impl ModelLimits {
    /// The window a provider is known to refuse a larger prompt at: the
    /// probed window (never under the recorded one), only when the model's
    /// own probe passed. An uncounted prompt is held for it; without it, for
    /// its bytes.
    fn probed_window(self) -> Option<u64> {
        self.held_window
            .map(|probed| probed.max(self.context_window))
    }

    /// The window a reported prompt is checked against after settlement:
    /// the probed window, else the recorded one.
    fn hold_window(&self) -> u64 {
        self.held_window
            .unwrap_or(self.context_window)
            .max(self.context_window)
    }
}

/// The output tokens a funded attempt is held for (owner decision
/// 2026-11-21), under its wire `max_tokens`: what a step typically writes.
/// Output past it is still charged at settlement (an `ai_hold_overrun`).
pub const OUTPUT_HOLD_TOKENS: u64 = 8_192;

/// Room held for the answer after a thinking budget.
const THINKING_ANSWER_TOKENS: u64 = 1_024;

/// A prompt over this many tokens by its byte bound is counted before it
/// is held, where its route can count it: a count holds it near its real
/// size instead of its bytes.
pub const COUNT_ABOVE_TOKENS: u64 = 20_000;

/// A prompt's token count, and how far the hold trusts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptCount {
    /// The count from the provider's or gateway's `count_tokens`.
    pub tokens: u64,
    /// Whether the count is the provider's own: Anthropic counting its
    /// own request, or Vercel passing a Claude count through
    /// (`estimated: false`). Any other count is an estimate.
    pub exact: bool,
    /// A local tokenizer's count of the same prompt, when the host has
    /// one. An estimate is held for the larger of the two.
    pub local: Option<u64>,
}

/// An exact count is held at 102% of itself plus role framing.
const EXACT_MARGIN_PERCENT: u64 = 102;
const EXACT_FRAMING_TOKENS: u64 = PROVIDER_FRAMING_TOKENS;

/// An estimate is held at 130% of itself plus role and tool-use framing:
/// it may count another vendor's prompt short.
const ESTIMATE_MARGIN_PERCENT: u64 = 130;
const ESTIMATE_FRAMING_TOKENS: u64 = PROVIDER_FRAMING_TOKENS + TOOL_USE_FRAMING_TOKENS;

/// An estimate is held for at least the byte bound divided by this.
const ESTIMATE_MIN_BYTES_PER_TOKEN: u64 = 3;

impl PromptCount {
    /// The prompt tokens this count is held for: an exact count x 1.02 + 64,
    /// an estimate (the larger of the gateway's and the local count)
    /// x 1.30 + 4,160. Never above the byte bound, which the caller applies.
    #[must_use]
    pub fn held(&self) -> u64 {
        let (tokens, percent, framing) = if self.exact {
            (self.tokens, EXACT_MARGIN_PERCENT, EXACT_FRAMING_TOKENS)
        } else {
            let tokens = self
                .local
                .map_or(self.tokens, |local| local.max(self.tokens));
            (tokens, ESTIMATE_MARGIN_PERCENT, ESTIMATE_FRAMING_TOKENS)
        };
        let scaled = (u128::from(tokens) * u128::from(percent)).div_ceil(100);
        u64::try_from(scaled)
            .unwrap_or(u64::MAX)
            .saturating_add(framing)
    }

    /// The prompt held for this count of a prompt whose byte bound is
    /// `bound`: [`Self::held`], never above the bound. An estimate is also
    /// never held under a third of the bound (a prompt runs well under three
    /// bytes a token only when the estimate is short), so a low estimate
    /// cannot hold a large prompt short.
    #[must_use]
    pub fn held_within(&self, bound: u64) -> u64 {
        let held = if self.exact {
            self.held()
        } else {
            self.held().max(bound / ESTIMATE_MIN_BYTES_PER_TOKEN)
        };
        bound.min(held)
    }

    /// The largest count whose hold stays under `threshold`: what a
    /// conversation on a tiered model must stay under so its attempts are
    /// not refused past the standard price.
    #[must_use]
    pub fn largest_under(threshold: u64, exact: bool) -> u64 {
        let (percent, framing) = if exact {
            (EXACT_MARGIN_PERCENT, EXACT_FRAMING_TOKENS)
        } else {
            (ESTIMATE_MARGIN_PERCENT, ESTIMATE_FRAMING_TOKENS)
        };
        // held(t) < threshold  <=>  ceil(t * p / 100) <= threshold - framing - 1
        //                      <=>  t <= (threshold - framing - 1) * 100 / p
        let room = threshold.saturating_sub(framing).saturating_sub(1);
        let largest = u128::from(room) * 100 / u128::from(percent);
        u64::try_from(largest).unwrap_or(u64::MAX)
    }
}

/// A funded attempt's hold, and the most it can use whatever it is held
/// for (its byte bound and its wire output limit).
pub(crate) struct Hold {
    pub(crate) held: TrustedTokenUsage,
    pub(crate) worst: TrustedTokenUsage,
}

impl ProviderSupport {
    /// A model name that covers every model of the support's provider, for a
    /// gateway whose models are reviewed as data: which may run is its route
    /// allowlist's call, and each is charged only at its own published rate
    /// (admission fails without one). Never use it for a provider whose
    /// calls are not gated by an allowlist.
    pub const ANY_MODEL: &'static str = "*";

    /// A profile that refuses `model` on `protocol` before anything is sent
    /// or held. Listed ahead of an [`Self::ANY_MODEL`] profile, it carves a
    /// model out of it: one whose per-request price the single-rate funded
    /// hold cannot express (Claude Haiku 5.5's tier above 100k prompt tokens,
    /// under the funded prompt ceiling).
    #[must_use]
    pub fn refuse(model: ProviderModel, protocol: WireProtocol) -> Self {
        Self {
            model,
            protocol,
            input_token_ceiling: 0,
            output_token_ceiling: 0,
            zero_usage_is_missing: true,
            counted_on_gateway: false,
            long_tier_threshold: None,
        }
    }

    /// Whether this profile only refuses ([`Self::refuse`]).
    #[must_use]
    pub fn is_refusal(&self) -> bool {
        self.input_token_ceiling == 0 && self.output_token_ceiling == 0
    }

    /// Whether this profile serves `model` on `protocol`: the exact model, or
    /// any model of its provider when its model is [`Self::ANY_MODEL`].
    pub fn covers(&self, model: &ProviderModel, protocol: WireProtocol) -> bool {
        self.protocol == protocol
            && (&self.model == model
                || (self.model.model() == Self::ANY_MODEL
                    && self.model.provider() == model.provider()))
    }

    /// The token budget a funded attempt of `body` is held for, after
    /// clamping its output limit on the wire: one prompt (the body's size plus
    /// provider framing) and one generation.
    /// Public so end-to-end money tests check the real hold, not a copy of it.
    pub fn constrain(&self, body: &mut Value) -> Result<TrustedTokenUsage, MeteringError> {
        self.constrain_measured(body, None)
    }

    /// Whether `body`'s byte bound is large enough that its prompt is
    /// counted before it is held ([`COUNT_ABOVE_TOKENS`]).
    pub fn needs_count(&self, body: &Value) -> bool {
        prompt_bound(body) > COUNT_ABOVE_TOKENS
    }

    /// Whether Vercel's count of a prompt for `model` may be held as exact:
    /// only a Claude model, only when this profile is marked as counted
    /// there, and only when Vercel says the count is not an estimate.
    pub fn counts_on_gateway(&self, model: &ProviderModel) -> bool {
        let claude = model.provider() == super::gateway::VERCEL_PROVIDER
            && model
                .model()
                .starts_with(super::gateway::VERCEL_CLAUDE_PREFIX);
        self.counted_on_gateway && claude
    }

    /// Every refusal [`Self::constrain_with`] can make without a count
    /// (unsupported content or tools, a missing output limit, ...), checked
    /// on a copy so a request that will be refused anyway is never sent out
    /// to be counted. The long-tier backstop is left to the count.
    pub(crate) fn refusal_before_count(
        &self,
        body: &Value,
        limits: Option<ModelLimits>,
    ) -> Result<(), MeteringError> {
        self.constrain_untiered(&mut body.clone(), None, limits)
            .map(drop)
    }

    /// [`Self::constrain`] for a prompt whose size was counted.
    pub fn constrain_measured(
        &self,
        body: &mut Value,
        measured: Option<PromptCount>,
    ) -> Result<TrustedTokenUsage, MeteringError> {
        self.constrain_with(body, measured, None)
    }

    /// [`Self::constrain_measured`] with the model's reviewed `limits`, when
    /// its route has them. The wire output limit is clamped to the model's
    /// own maximum as well as the profile's ceiling, before the thinking
    /// budget is checked against it. The prompt is held for the smaller of
    /// its byte bound and its count with a margin ([`PromptCount::held_within`]);
    /// without a count, for the smaller of its byte bound and the model's
    /// probed window ([`ModelLimits::held_window`]), else its byte bound. A tiered model held at or
    /// over its long tier is refused ([`MeteringError::PastStandardPrice`]).
    pub fn constrain_with(
        &self,
        body: &mut Value,
        measured: Option<PromptCount>,
        limits: Option<ModelLimits>,
    ) -> Result<TrustedTokenUsage, MeteringError> {
        self.constrain_budget(&self.model, body, measured, limits)
            .map(|hold| hold.held)
    }

    /// [`Self::constrain_with`] for `model`, which the backstop refusal
    /// names. The tier is the profile's ([`Self::long_tier_threshold`]) or
    /// the route row's, whichever is lower.
    pub(crate) fn constrain_budget(
        &self,
        model: &ProviderModel,
        body: &mut Value,
        measured: Option<PromptCount>,
        limits: Option<ModelLimits>,
    ) -> Result<Hold, MeteringError> {
        let hold = self.constrain_untiered(body, measured, limits)?;
        let usage = hold.held;
        let threshold = self
            .long_tier_threshold
            .into_iter()
            .chain(limits.and_then(|limits| limits.long_tier_threshold))
            .min();
        if let Some(threshold) = threshold
            && usage.input() >= threshold
        {
            tracing::warn!(
                model = %model.model(),
                threshold,
                held_prompt_tokens = usage.input(),
                counted = measured.is_some(),
                "funded prompt refused: its hold reaches the model's long price tier"
            );
            return Err(MeteringError::PastStandardPrice(model.model().to_owned()));
        }
        Ok(hold)
    }

    fn constrain_untiered(
        &self,
        body: &mut Value,
        measured: Option<PromptCount>,
        limits: Option<ModelLimits>,
    ) -> Result<Hold, MeteringError> {
        if self.input_token_ceiling == 0 || self.output_token_ceiling == 0 {
            return Err(unsupported("the funded profile has a zero ceiling"));
        }
        if let Some(reason) = unmetered_request(body) {
            return Err(unsupported(reason));
        }
        // Built-in provider tools can have non-token charges. Only client-side
        // function tools belong to these profiles.
        if let Some(tools) = body.get("tools").and_then(Value::as_array) {
            for tool in tools {
                let supported = match self.protocol {
                    WireProtocol::Anthropic => tool.get("type").is_none_or(|t| t == "custom"),
                    WireProtocol::Responses | WireProtocol::ChatCompletions => {
                        tool.get("type").is_some_and(|t| t == "function")
                    }
                    WireProtocol::Gemini => tool.as_object().is_some_and(|t| {
                        t.get("functionDeclarations").is_some_and(Value::is_array)
                            && t.iter().all(|(key, value)| {
                                key == "functionDeclarations" || value.is_null()
                            })
                    }),
                };
                if !supported {
                    return Err(unsupported("a provider-side tool"));
                }
            }
        }
        // Rig 0.41 ignores generic max_tokens when Gemini generation_config is
        // absent. Install the verified ceiling on the actual wire request.
        if self.protocol == WireProtocol::Gemini {
            let object = body.as_object_mut().ok_or(MeteringError::Unsupported)?;
            let config = object
                .entry("generationConfig")
                .or_insert_with(|| serde_json::json!({}));
            if config.is_null() {
                *config = serde_json::json!({});
            }
            config
                .as_object_mut()
                .ok_or(MeteringError::Unsupported)?
                .entry("maxOutputTokens")
                .or_insert(Value::from(self.output_token_ceiling));
        }
        // Agent turns leave the Responses limit unset so the model may use its
        // maximum; a metered call still needs the verified ceiling on the wire.
        if self.protocol == WireProtocol::Responses {
            body.as_object_mut()
                .ok_or(MeteringError::Unsupported)?
                .entry("max_output_tokens")
                .or_insert(Value::from(self.output_token_ceiling));
        }
        let pointer = match self.protocol {
            WireProtocol::Anthropic => "/max_tokens",
            WireProtocol::Responses => "/max_output_tokens",
            WireProtocol::ChatCompletions if body.get("max_completion_tokens").is_some() => {
                "/max_completion_tokens"
            }
            WireProtocol::ChatCompletions => "/max_tokens",
            WireProtocol::Gemini => "/generationConfig/maxOutputTokens",
        };
        let limit = body
            .pointer_mut(pointer)
            .ok_or_else(|| unsupported("no output limit"))?;
        let output = limit
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or_else(|| unsupported("no output limit"))?
            .min(self.output_token_ceiling)
            .min(limits.map_or(u64::MAX, |limits| limits.max_output));
        *limit = Value::from(output);
        let thinking = body
            .pointer("/thinking/budget_tokens")
            .and_then(Value::as_u64);
        if thinking.is_some_and(|thinking| thinking >= output) {
            return Err(unsupported("a thinking budget at or over the output limit"));
        }
        // The generation is held for what a step typically writes, not the
        // wire limit: most steps write a few thousand tokens, and one that
        // writes more is still charged its usage at settlement. A thinking
        // budget is held whole, with room to answer after it.
        let held_output = output.min(OUTPUT_HOLD_TOKENS.max(thinking.map_or(0, |thinking| {
            thinking.saturating_add(THINKING_ANSWER_TOKENS)
        })));
        // One prompt ceiling and one generation ceiling: uncached input, cache
        // reads and cache writes share the prompt, and reasoning is part of the
        // output, so `TokenRates::ceiling` prices each family once at its
        // dearest rate. Unused capacity is released at settlement.
        if let Some(limits) = limits
            && (limits.context_window == 0 || limits.max_output == 0)
        {
            return Err(unsupported("the route has a zero window or output limit"));
        }
        // A byte-level token covers at least one byte, so the prompt cannot
        // exceed the body's size plus the provider's own framing (roles, the
        // tool-use system prompt). A count holds it near its real size, with
        // a margin for how far the count can be off. Without one, only a
        // window the model's own probe showed the provider enforcing bounds
        // it; otherwise it is held for its bytes, and a prompt too dear for
        // the payer is refused by the platform for credit, never undercounted
        // here. Settlement charges the provider's reported usage whatever
        // was held.
        let bound = prompt_bound(body);
        let prompt = match measured {
            Some(count) => count.held_within(bound),
            None => limits
                .and_then(ModelLimits::probed_window)
                .map_or(bound, |window| bound.min(window)),
        };
        Ok(Hold {
            held: TrustedTokenUsage::from_disjoint(prompt, held_output, 0, 0, 0),
            worst: TrustedTokenUsage::from_disjoint(bound, output, 0, 0, 0),
        })
    }
}

/// The most tokens `body`'s prompt can be: its size, since a token covers at
/// least one byte, plus provider framing.
fn prompt_bound(body: &Value) -> u64 {
    let framing = if body.get("tools").is_some() {
        PROVIDER_FRAMING_TOKENS + TOOL_USE_FRAMING_TOKENS
    } else {
        PROVIDER_FRAMING_TOKENS
    };
    u64::try_from(serde_json::to_vec(body).map_or(usize::MAX, |b| b.len()))
        .unwrap_or(u64::MAX)
        .saturating_add(framing)
}

/// Tokens a provider adds around a request's own content: role and turn
/// markers.
const PROVIDER_FRAMING_TOKENS: u64 = 64;

/// Tokens the provider's tool-use system prompt adds when a request carries
/// tools (Anthropic documents a few hundred).
const TOOL_USE_FRAMING_TOKENS: u64 = 4_096;

/// [`MeteringError::Unsupported`], logged with `reason`: fixed text of ours
/// naming what in the request metering cannot bound or price, never content.
fn unsupported(reason: &'static str) -> MeteringError {
    tracing::warn!(
        reason,
        "funded call refused: metering cannot bound or price it"
    );
    MeteringError::Unsupported
}

/// What in `body` metering cannot bound or price, if anything.
fn unmetered_request(body: &Value) -> Option<&'static str> {
    if unsupported_content(body) {
        return Some("image, file, audio or long-lived cache content");
    }
    if body.get("prediction").is_some() {
        return Some("a predicted output");
    }
    // Remote MCP servers run tools the provider bills outside the token
    // budget.
    if body.get("mcp_servers").is_some() {
        return Some("remote MCP servers");
    }
    if body
        .get("service_tier")
        .is_some_and(|tier| tier != "default")
    {
        return Some("a service tier");
    }
    if body.get("speed").is_some() {
        return Some("a speed setting");
    }
    if body.get("n").is_some_and(|n| n.as_u64() != Some(1))
        || body
            .pointer("/generationConfig/candidateCount")
            .is_some_and(|n| n.as_u64() != Some(1))
    {
        return Some("more than one completion");
    }
    None
}

/// Multimodal and alternate-TTL requests require different rate provenance.
/// Inspect content envelopes, not user text, function arguments or tool schemas.
fn unsupported_content(value: &Value) -> bool {
    match value {
        Value::Array(values) => values.iter().any(unsupported_content),
        Value::Object(object) => {
            if matches!(
                object.get("type").and_then(Value::as_str),
                Some(
                    "image"
                        | "image_url"
                        | "input_image"
                        | "document"
                        | "input_file"
                        | "audio"
                        | "input_audio"
                )
            ) || object.contains_key("inlineData")
                || object.contains_key("fileData")
                || value
                    .pointer("/cache_control/ttl")
                    .is_some_and(|ttl| ttl != "5m")
            {
                return true;
            }
            [
                "messages",
                "contents",
                "content",
                "parts",
                "system",
                "systemInstruction",
            ]
            .into_iter()
            .any(|key| object.get(key).is_some_and(unsupported_content))
                || (object.get("type").is_none()
                    && object.get("input").is_some_and(unsupported_content))
        }
        _ => false,
    }
}

/// Immutable attribution and capability for one logical run. Clones share only a
/// fail-closed latch, never mutable payer/model attribution on a shared router.
#[derive(Clone)]
pub struct MeteringContext {
    run_id: RunId,
    mode: FinancialMode,
    capability: FinancialCapability,
    tracking: Option<Arc<dyn UsageTracking>>,
    per_call: Option<PerCallUsage>,
    /// A one-shot completion's scope ([`Self::single_call`]).
    single_call: bool,
    usage: UsageContext,
    support: Arc<Vec<ProviderSupport>>,
    stopped: Arc<AtomicBool>,
    /// Finer product-analytics feature label for this scope's calls
    /// ([`super::generation_analytics::CODER_LABEL`]); never affects billing.
    analytics_label: Option<&'static str>,
}

impl MeteringContext {
    /// Label this scope's calls in product analytics (for example as the
    /// sandbox coder's). Billing attribution is unchanged.
    pub fn with_analytics_label(mut self, label: &'static str) -> Self {
        self.analytics_label = Some(label);
        self
    }

    /// Stable financial run identity for the host's durable completion marker.
    pub fn run_id(&self) -> RunId {
        self.run_id
    }

    /// Bind trusted attribution and activation facts before entering an AI call.
    pub fn new(
        mode: FinancialMode,
        capability: FinancialCapability,
        usage: UsageContext,
        support: Vec<ProviderSupport>,
    ) -> Self {
        let run_id = usage
            .request
            .and_then(|id| RunId::try_from(id).ok())
            .unwrap_or_else(RunId::new);
        Self {
            run_id,
            mode,
            capability,
            tracking: None,
            per_call: None,
            single_call: false,
            usage,
            support: Arc::new(support),
            stopped: Arc::new(AtomicBool::new(false)),
            analytics_label: None,
        }
    }

    /// Bind observational recording to immutable, trusted operation attribution.
    /// No funding service or provider budget/profile is required or consulted.
    pub fn tracking_only(tracking: Arc<dyn UsageTracking>, usage: UsageContext) -> Self {
        let mut context = Self::new(
            FinancialMode::TrackingOnly,
            FinancialCapability::Unavailable,
            usage,
            vec![],
        );
        context.tracking = Some(tracking);
        context
    }

    /// The scope of a platform-overhead call ([`ai_usage::is_platform_overhead`]):
    /// a session name or activity line the platform pays for itself. It is
    /// explicitly exempt (`NonFinancial(InternalWork)`): no hold, no journal
    /// entry, no charge. A prepaid transport admits it where it refuses every
    /// other unfunded call; its usage row is recorded but never counted.
    pub(crate) fn platform_overhead(
        tracking: Option<Arc<dyn UsageTracking>>,
        usage: UsageContext,
    ) -> Self {
        let mut context = Self::new(
            FinancialMode::NonFinancial(ExclusionReason::InternalWork),
            FinancialCapability::Unavailable,
            usage,
            vec![],
        );
        context.tracking = tracking;
        context
    }

    /// Whether this is a [`Self::platform_overhead`] scope.
    pub(crate) fn is_platform_overhead(&self) -> bool {
        self.mode == FinancialMode::NonFinancial(ExclusionReason::InternalWork)
    }

    /// Bridge analytics injection to per-attempt tracking. Financial scopes remain
    /// strict; observational child operations bind their own user/feature/entity.
    ///
    /// A platform-overhead feature always gets its own overhead scope, even
    /// inside a funded one: the platform pays for it, so it is never held or
    /// charged against the run it happens to run beside.
    pub fn for_operation(recorder: &dyn UsageRecorder, usage: &UsageContext) -> Option<Self> {
        if ai_usage::is_platform_overhead(usage.feature) {
            // Observation still applies: the recorder's journal, or the one an
            // unfunded enclosing scope carries. Never a funded run's journal:
            // an entry there would be counted against that run's payer.
            let tracking = recorder.tracking().or_else(|| {
                Self::current()
                    .filter(|current| !current.activated())
                    .and_then(|current| current.tracking)
            });
            return Some(Self::platform_overhead(tracking, usage.clone()));
        }
        if let Some(mut current) = Self::current() {
            if current.activated() {
                return Some(current);
            }
            current.per_call = None;
            current.single_call = false;
            if let Some(tracking) = &current.tracking {
                if current.usage.user == usage.user
                    && current.usage.feature == usage.feature
                    && current.usage.entity == usage.entity
                {
                    return Some(current);
                }
                let tracking = recorder.tracking().unwrap_or_else(|| tracking.clone());
                return Some(Self::tracking_only(tracking, usage.clone()));
            }
            // Mask a parent session's per-call scope even without observational tracking.
            current.usage = usage.clone();
            current.tracking = recorder.tracking();
            return Some(current);
        }
        recorder
            .tracking()
            .map(|tracking| Self::tracking_only(tracking, usage.clone()))
    }

    /// Bind per-call cost attribution for models with speed or context-dependent rates.
    /// This uses the existing usage recorder; it never enables financial admission.
    ///
    /// `model` is the id usage is recorded under (`ModelRouter::metered_model`).
    /// Every gateway id (`openrouter/`, `vercel/`) records per call: its price
    /// may carry a long tier (from the OpenRouter catalog or
    /// `ai_gateway_catalog`), which a turn's summed row would overcharge.
    pub(crate) fn for_session(
        recorder: Arc<dyn UsageRecorder>,
        usage: &UsageContext,
        model: &str,
        speed: ModelSpeed,
    ) -> Option<Self> {
        let context = Self::for_operation(recorder.as_ref(), usage);
        if !(ModelSpeed::has_per_call_pricing(model) || is_gateway_metered(model))
            || context.as_ref().is_some_and(Self::activated)
        {
            return context;
        }
        let mut context = context.unwrap_or_else(|| {
            Self::new(
                FinancialMode::Legacy,
                FinancialCapability::Unavailable,
                usage.clone(),
                vec![],
            )
        });
        context.per_call = Some(PerCallUsage::new(recorder, usage.clone(), model, speed));
        Some(context)
    }

    pub(crate) fn records_per_call(&self) -> bool {
        self.per_call.is_some()
    }

    /// The scope of a one-shot completion: one provider call, so its one usage
    /// row is a per-call row. `context` is what `for_operation` gave, if
    /// anything; a parent session's per-call scope is already masked there.
    pub(crate) fn single_call(context: Option<Self>, usage: &UsageContext) -> Self {
        let mut context = context.unwrap_or_else(|| {
            Self::new(
                FinancialMode::Legacy,
                FinancialCapability::Unavailable,
                usage.clone(),
                vec![],
            )
        });
        context.single_call = true;
        context
    }

    /// Whether every usage row this scope writes covers exactly one provider
    /// call: financial attempts, per-call sessions, and one-shot completions.
    /// A call sent through a gateway runs only in such a scope.
    pub(crate) fn records_each_call(&self) -> bool {
        self.activated() || self.per_call.is_some() || self.single_call
    }

    /// Run a completion, structured generation or session operation in this scope.
    /// This does not automatically propagate into arbitrary `tokio::spawn` calls.
    pub async fn scope<F: Future>(&self, future: F) -> F::Output {
        // Boxed so nested scopes do not grow one future past a stack.
        let future = Box::pin(future);
        if self.activated() {
            // Provider clients outside this transport see the funded scope
            // and refuse, since their calls cannot be funded or charged.
            REQUEST
                .scope(self.clone(), ai_usage::within_funded_scope(future))
                .await
        } else {
            REQUEST.scope(self.clone(), future).await
        }
    }

    pub(crate) fn require_usage(usage: &UsageContext) -> Result<(), MeteringError> {
        // Platform overhead runs in its own scope ([`Self::for_operation`]).
        if ai_usage::is_platform_overhead(usage.feature) {
            return Ok(());
        }
        if let Some(context) = Self::current().filter(Self::activated) {
            context.capability.for_mode(context.mode)?;
            if context.usage.user != usage.user
                || context.usage.feature != usage.feature
                || context.usage.entity != usage.entity
            {
                return Err(MeteringError::AttributionMismatch);
            }
        }
        Ok(())
    }

    /// Capture an immutable scope before spawning a task.
    pub fn current() -> Option<Self> {
        REQUEST.try_with(Clone::clone).ok()
    }

    /// Explicitly carry a captured scope across task boundaries. Construct transport
    /// calls inside the scoped async block: they can capture context at creation.
    pub async fn carry<F: Future>(context: Option<Self>, future: F) -> F::Output {
        match context {
            Some(context) => context.scope(future).await,
            None => future.await,
        }
    }

    pub(crate) fn activated(&self) -> bool {
        self.mode == FinancialMode::Activated
    }

    pub(crate) fn enabled(&self) -> bool {
        self.activated() || self.tracking.is_some() || self.per_call.is_some()
    }

    /// The funded wire profile for `model`, when this scope funds it.
    pub(crate) fn funded_support(
        &self,
        model: &ProviderModel,
        protocol: WireProtocol,
    ) -> Option<&ProviderSupport> {
        if !self.activated() {
            return None;
        }
        self.support
            .iter()
            .find(|support| support.covers(model, protocol))
    }

    /// The refusals a funded attempt can meet before any network call: a
    /// run already stopped, or no financial capability. Checked before a
    /// prompt is sent out to be counted.
    pub(crate) fn funded_precheck(&self) -> Result<(), MeteringError> {
        if self.stopped.load(Ordering::Acquire) {
            return Err(MeteringError::Stopped);
        }
        self.capability.for_mode(self.mode)?;
        Ok(())
    }

    pub(crate) async fn begin(
        &self,
        model: ProviderModel,
        protocol: WireProtocol,
        body: &mut Value,
        measured_prompt: Option<PromptCount>,
        limits: Option<ModelLimits>,
    ) -> Result<Attempt, MeteringError> {
        let pricing = self
            .per_call
            .as_ref()
            .filter(|pricing| pricing.matches(&model, body))
            .cloned();
        if self.per_call.is_some() && pricing.is_none() {
            return Err(MeteringError::Unsupported);
        }
        // Vercel serves many vendors behind one Anthropic-shaped endpoint; an
        // all-zero usage block from it is not proof of a free call.
        let model_is_vercel = model.provider() == super::gateway::VERCEL_PROVIDER;
        if let Some(service) = &self.tracking
            && !self.activated()
        {
            let request = TrackedInvocation {
                run_id: self.run_id,
                invocation_id: InvocationId::new(),
                user: self.usage.user.clone(),
                feature: self.usage.feature,
                entity: self.usage.entity,
                model: model.clone(),
                occurred_at: Utc::now(),
            };
            let _ = service.begin(request.clone()).await.inspect_err(|error| {
                tracing::error!(invocation_id = ?request.invocation_id, error = ?error, "observation begin failed; provider execution continues");
            });
            return Ok(Attempt {
                id: request.invocation_id,
                service: AttemptRecorder::Tracking {
                    service: service.clone(),
                    request,
                },
                context: self.clone(),
                protocol,
                pricing,
                // Unreviewed compatible endpoints may return zero sentinels.
                zero_usage_is_missing: protocol == WireProtocol::ChatCompletions || model_is_vercel,
                gateway_cost_usd: None,
                window_check: None,
                warm: None,
                observation: Observation::new(model),
            });
        }
        if self.per_call.is_some() && !self.activated() {
            return Ok(Attempt {
                id: InvocationId::new(),
                service: AttemptRecorder::Legacy,
                context: self.clone(),
                protocol,
                pricing,
                zero_usage_is_missing: model_is_vercel,
                gateway_cost_usd: None,
                window_check: None,
                warm: None,
                observation: Observation::new(model),
            });
        }
        if self.stopped.load(Ordering::Acquire) {
            return Err(MeteringError::Stopped);
        }
        self.capability.for_mode(self.mode)?;
        let FinancialCapability::Available(service) = &self.capability else {
            return Err(FinancialError::CapabilityUnavailable.into());
        };
        let support = self
            .support
            .iter()
            .find(|p| p.covers(&model, protocol))
            .ok_or_else(|| unsupported("no funded profile covers the model"))?
            .clone();
        let Hold {
            held: token_budget,
            worst: worst_case,
        } = support.constrain_budget(&model, body, measured_prompt, limits)?;
        // The part of the prompt the provider has just cached for this
        // conversation is held at the cache-read rate (the tier backstop
        // above judged the whole prompt). Anthropic Messages only.
        let started = std::time::Instant::now();
        let warm = (protocol == WireProtocol::Anthropic)
            .then(|| {
                let conversation = self.usage.agent_session_id.or(self.usage.entity);
                warm::WarmKey::of(
                    self.usage.user.as_ref(),
                    conversation.map(|id| id.as_u128()),
                    &model,
                )
            })
            .flatten()
            .map(|key| WarmNext {
                shape: warm::RequestShape::of(body),
                key,
                started,
            });
        let cached = warm.as_ref().map_or(0, |next| {
            warm::cached_tokens(&next.key, &next.shape, started).min(token_budget.input())
        });
        let token_budget = TrustedTokenUsage::from_disjoint(
            token_budget.input() - cached,
            token_budget.output(),
            cached,
            0,
            0,
        );
        // Checked after settlement: a reported prompt over the recorded
        // window means the provider no longer refuses at it.
        let window_check = limits.map(|limits| WindowCheck {
            model: format!("{}/{}", model.provider(), model.model()),
            recorded_window: limits.hold_window(),
        });
        let request = BeginInvocation {
            run_id: self.run_id,
            invocation_id: InvocationId::new(),
            user: self.usage.user.clone(),
            feature: self.usage.feature,
            entity: self.usage.entity,
            model: model.clone(),
            occurred_at: Utc::now(),
            token_budget,
            worst_case,
        };
        let result = service.begin(request.clone()).await;
        let admission = result.inspect_err(|_| self.stopped.store(true, Ordering::Release))?;
        if admission.disposition != WriteDisposition::Inserted {
            self.stopped.store(true, Ordering::Release);
            return Err(MeteringError::Replayed);
        }
        request.check_replay(&admission.value.request)?;
        admission.value.rate.require_model(&request.model)?;
        let attempt = Attempt {
            id: request.invocation_id,
            service: AttemptRecorder::Financial(service.clone()),
            context: self.clone(),
            protocol: support.protocol,
            pricing: None,
            zero_usage_is_missing: support.zero_usage_is_missing || model_is_vercel,
            gateway_cost_usd: None,
            window_check,
            warm,
            observation: Observation::new(model),
        };
        let rate = &admission.value.rate.tokens;
        // A rate that prices cache tokens at zero would let an Anthropic
        // request, which always asks for prompt caching, run them uncharged.
        let uncharged_cache = support.protocol == WireProtocol::Anthropic
            && (rate.cache_read == 0 || rate.cache_write == 0);
        if admission.value.funding.invocation_id != request.invocation_id
            || uncharged_cache
            || rate.ceiling(token_budget)? > admission.value.funding.maximum_public_usage
        {
            self.stopped.store(true, Ordering::Release);
            // Nothing was sent: finish the admitted attempt as a provider
            // failure without usage, which settles at zero and frees its hold.
            let mut attempt = attempt;
            attempt.observation.sent = false;
            if let Err(error) = attempt
                .finish(
                    ProviderOutcome::Failed,
                    UsageEvidence::Missing(UnresolvedReason::UsageNotReported),
                    None,
                )
                .await
            {
                tracing::error!(?error, "refused AI attempt could not be finished");
            }
            return Err(unsupported(
                "the admitted funding does not cover the hold, or the rate prices cache at zero",
            ));
        }
        Ok(attempt)
    }
}

enum AttemptRecorder {
    Legacy,
    Financial(Arc<dyn FinancialUsage>),
    Tracking {
        service: Arc<dyn UsageTracking>,
        request: TrackedInvocation,
    },
}

pub(crate) struct Attempt {
    pub(crate) id: InvocationId,
    service: AttemptRecorder,
    context: MeteringContext,
    pub(crate) protocol: WireProtocol,
    pub(crate) zero_usage_is_missing: bool,
    pricing: Option<PerCallUsage>,
    /// The cost a gateway reported for this call (USD), reconciled against
    /// our own price once it is known; never billed from.
    gateway_cost_usd: Option<f64>,
    /// The route's recorded window, to check the reported prompt against.
    window_check: Option<WindowCheck>,
    /// The conversation and request shape this attempt records as warm once
    /// it reports cache use ([`warm`]).
    warm: Option<WarmNext>,
    /// What product analytics records about the attempt.
    observation: Observation,
}

/// What a funded attempt leaves for its conversation's next one.
struct WarmNext {
    key: warm::WarmKey,
    shape: warm::RequestShape,
    started: std::time::Instant,
}

/// The facts about an attempt that product analytics needs and settlement
/// does not: never any request or response content.
struct Observation {
    model: ProviderModel,
    started: std::time::Instant,
    http_status: Option<u16>,
    streamed: bool,
    /// False for an attempt refused before anything was sent.
    sent: bool,
    /// The prompt's count with the model's own tokenizer, when it has one,
    /// to log against the prompt the provider bills.
    local_count: Option<LocalCount>,
}

impl Observation {
    fn new(model: ProviderModel) -> Self {
        Self {
            model,
            started: std::time::Instant::now(),
            http_status: None,
            streamed: false,
            sent: true,
            local_count: None,
        }
    }
}

/// A funded attempt's model and the context window its route recorded.
#[derive(Clone)]
pub(crate) struct WindowCheck {
    model: String,
    recorded_window: u64,
}

/// How far a reported prompt (uncached input plus cache reads and writes) is
/// over `recorded_window`, if it is.
pub(crate) fn window_overrun(usage: &UsageEvidence, recorded_window: u64) -> Option<u64> {
    let UsageEvidence::Reported(tokens) = usage else {
        return None;
    };
    let prompt = tokens
        .input()
        .saturating_add(tokens.cache_read())
        .saturating_add(tokens.cache_write());
    (prompt > recorded_window).then_some(prompt)
}

impl Attempt {
    /// This attempt with the cost its gateway reported, if any.
    pub(crate) fn with_gateway_cost(mut self, gateway_cost_usd: Option<f64>) -> Self {
        self.gateway_cost_usd = gateway_cost_usd;
        self
    }

    /// This attempt with the provider's HTTP status, for analytics.
    pub(crate) fn with_http_status(mut self, status: u16) -> Self {
        self.observation.http_status = Some(status);
        self
    }

    /// This attempt with its prompt's local count
    /// ([`super::prompt_count::local_prompt_count`]), logged at settlement
    /// against the prompt the provider bills.
    pub(crate) fn with_local_count(mut self, count: Option<LocalCount>) -> Self {
        self.observation.local_count = count;
        self
    }

    /// Mark this attempt as a streamed response, for analytics.
    pub(crate) fn streamed(mut self) -> Self {
        self.observation.streamed = true;
        self
    }

    /// The analytics record for this attempt, ending with `outcome` and `usage`.
    fn generation_record(
        &self,
        outcome: ProviderOutcome,
        usage: UsageEvidence,
        latency: std::time::Duration,
        priced_cost_usd: Option<f64>,
    ) -> GenerationRecord {
        let usage_context = &self.context.usage;
        GenerationRecord {
            user: usage_context.user.clone(),
            feature: usage_context.feature,
            label: self.context.analytics_label,
            agent_session_id: usage_context.agent_session_id.map(|id| id.to_string()),
            agent_turn_id: usage_context.agent_turn_id.map(|id| id.to_string()),
            run_id: self.context.run_id.as_uuid().to_string(),
            invocation_id: self.id.as_uuid().to_string(),
            provider: self.observation.model.provider().to_owned(),
            model: self.observation.model.model().to_owned(),
            outcome,
            usage,
            latency,
            http_status: self.observation.http_status,
            streamed: self.observation.streamed,
            priced_cost_usd,
            gateway_cost_usd: self.gateway_cost_usd,
            funded: self.context.activated(),
            refusal: None,
        }
    }

    pub(crate) fn record_cost(
        &self,
        usage: UsageEvidence,
        delivered_speed: Option<&str>,
    ) -> Result<(), MeteringError> {
        if let Some(pricing) = &self.pricing
            && let Err(error) =
                pricing.record_reported(usage, delivered_speed, self.gateway_cost_usd)
        {
            if self.activated() {
                return Err(error);
            }
            tracing::error!(invocation_id = ?self.id, ?error, "per-call usage not recorded; provider result preserved");
        }
        Ok(())
    }

    pub(crate) fn activated(&self) -> bool {
        self.context.activated()
    }

    /// Log at error level (it pages) when a funded call's reported prompt is
    /// over the window its route recorded: the provider no longer refuses at
    /// the window the hold relied on. Ids and counts only, never content.
    /// Returns the reported prompt when it is over.
    ///
    /// Also logs the prompt's local count ([`Self::report_local_count`]).
    pub(crate) fn report_window_overrun(&self, usage: &UsageEvidence) -> Option<u64> {
        self.report_local_count(usage);
        let check = self.window_check.as_ref()?;
        let reported = window_overrun(usage, check.recorded_window)?;
        tracing::error!(
            alert = "ai_prompt_over_recorded_window",
            model = %check.model,
            recorded_window = check.recorded_window,
            reported_prompt_tokens = reported,
            invocation_id = ?self.id,
            "a funded call's reported prompt is over its route's recorded context window"
        );
        Some(reported)
    }

    /// Log a call's local prompt count against the prompt its provider billed
    /// (uncached input plus cache reads and writes), so the count can be
    /// calibrated: at error level (it pages) when the bill is over the
    /// count's bound, which must never happen. Counts only, never content.
    /// Returns the billed prompt when it is over the bound.
    pub(crate) fn report_local_count(&self, usage: &UsageEvidence) -> Option<u64> {
        let count = self.observation.local_count?;
        let model = self.observation.model.model();
        let UsageEvidence::Reported(tokens) = usage else {
            tracing::info!(
                model,
                counted_prompt_tokens = count.tokens,
                bound_prompt_tokens = count.bound,
                invocation_id = ?self.id,
                "local prompt count; the provider reported no usage"
            );
            return None;
        };
        let billed = tokens
            .input()
            .saturating_add(tokens.cache_read())
            .saturating_add(tokens.cache_write());
        if billed > count.bound {
            tracing::error!(
                alert = "ai_prompt_over_local_count",
                model,
                counted_prompt_tokens = count.tokens,
                bound_prompt_tokens = count.bound,
                billed_prompt_tokens = billed,
                invocation_id = ?self.id,
                "a call billed more prompt tokens than its local count's bound"
            );
            return Some(billed);
        }
        tracing::info!(
            model,
            counted_prompt_tokens = count.tokens,
            bound_prompt_tokens = count.bound,
            billed_prompt_tokens = billed,
            invocation_id = ?self.id,
            "local prompt count against the billed prompt"
        );
        None
    }

    /// Spawn before awaiting so cancellation of the consumer cannot cancel delivery
    /// of evidence already observed. Delivery retries reuse the entire immutable
    /// value; HTTP executions always obtain a fresh invocation ID instead.
    pub(crate) async fn finish(
        self,
        outcome: ProviderOutcome,
        usage: UsageEvidence,
        provider_request_id: Option<ProviderRequestId>,
    ) -> Result<(), MeteringError> {
        if self.context.activated()
            && matches!(
                usage,
                UsageEvidence::Missing(
                    UnresolvedReason::UnsupportedDimensions | UnresolvedReason::UsageNotReported
                )
            )
        {
            self.context.stopped.store(true, Ordering::Release);
        }
        // A reported attempt is its conversation's latest: the next one may
        // count on the prompt it cached.
        if let (Some(next), UsageEvidence::Reported(tokens)) = (&self.warm, &usage) {
            warm::record(
                next.key.clone(),
                next.shape.clone(),
                next.started,
                tokens.cache_read().saturating_add(tokens.cache_write()),
            );
        }
        let latency = self.observation.started.elapsed();
        let evidence = FinalizeInvocation {
            invocation_id: self.id,
            occurred_at: Utc::now(),
            provider_request_id,
            outcome,
            usage,
        };
        let activated = self.context.activated();
        let delivered = tokio::spawn(async move {
            // Our journal's price, once the financial journal acknowledges it.
            let mut priced_cost_usd = None;
            let delivery = async {
                for retry in 0..3 {
                    let result = match &self.service {
                        AttemptRecorder::Legacy => Ok(()),
                        AttemptRecorder::Financial(service) => service
                            .finalize(evidence.clone())
                            .await
                            .map(|record| {
                                priced_cost_usd = priced_usd(&record.value);
                                let _ = reconcile_financial(&record.value, self.gateway_cost_usd);
                            }),
                        AttemptRecorder::Tracking { service, request } => {
                            // Retry begin as well: a lost acknowledgement must not lose
                            // the subsequent evidence or generate another execution ID.
                            match service.begin(request.clone()).await {
                                Ok(_) => service.finalize(evidence.clone()).await.map(|_| ()),
                                Err(error) => Err(error),
                            }
                        }
                    };
                    match result {
                        Ok(()) => return Ok(()),
                        Err(error) => {
                            tracing::error!(invocation_id = ?self.id, error = ?error, "provider evidence delivery failed");
                            if retry == 2 {
                                if !self.context.activated() {
                                    // Error logs above explicitly report failed persistence.
                                    // Observations must never become a provider denial.
                                    return Ok(());
                                }
                                self.context.stopped.store(true, Ordering::Release);
                                return Err(MeteringError::Financial(error));
                            }
                        }
                    }
                }
                unreachable!("bounded delivery loop always returns")
            };
            let result = delivery.await;
            if self.observation.sent {
                observe_generation(|| {
                    self.generation_record(
                        evidence.outcome,
                        evidence.usage,
                        latency,
                        priced_cost_usd,
                    )
                });
            }
            result
        }).await;
        match delivered {
            Ok(result) => result,
            Err(error) if !activated => {
                tracing::error!(error = ?error, "observation delivery task failed; persistence not acknowledged");
                Ok(())
            }
            Err(_) => Err(MeteringError::Stopped),
        }
    }
}

/// A priced journal record's public-rate cost in USD (picodollars to USD;
/// exact enough for analytics).
fn priced_usd(record: &ai_usage::financial::InvocationRecord) -> Option<f64> {
    match &record.state {
        ai_usage::financial::InvocationState::Priced { public_usage, .. } => {
            Some(public_usage.units() as f64 / 1e12)
        }
        _ => None,
    }
}

/// Reconcile a funded call's journal price with the cost its gateway
/// reported (`ai_usage::reconcile_gateway_cost`): an error log when ours is
/// more than 1% below the gateway's.
pub(crate) fn reconcile_financial(
    record: &ai_usage::financial::InvocationRecord,
    gateway: Option<f64>,
) -> Option<ai_usage::GatewayCostCheck> {
    let gateway = gateway?;
    let model = &record.admission.request.model;
    let model = format!("{}/{}", model.provider(), model.model());
    let ours = match &record.state {
        // Picodollars to USD; exact enough for a 1% comparison.
        ai_usage::financial::InvocationState::Priced { public_usage, .. } => {
            Some(public_usage.units() as f64 / 1e12)
        }
        _ => None,
    };
    Some(ai_usage::reconcile_gateway_cost(&model, ours, gateway))
}

/// Financial failures must propagate, unlike best-effort analytics failures.
#[derive(Debug, thiserror::Error)]
pub enum MeteringError {
    /// Failure from the financial domain, including exhausted funding.
    #[error(transparent)]
    Financial(#[from] FinancialError),
    /// Missing reviewed provider semantics or an enforceable execution budget.
    #[error("provider usage or execution budget support is not verified")]
    Unsupported,
    /// A previous admission may already have executed; never execute it again.
    #[error("replayed financial admission cannot execute the provider again")]
    Replayed,
    /// A previous financial failure prevents further attempts in this run.
    #[error("financial run stopped")]
    Stopped,
    /// The caller's attribution does not match the immutable financial scope.
    #[error("financial request attribution mismatch")]
    AttributionMismatch,
    /// A funded prompt on a tiered model is held at or over the prompt size
    /// where the model's long price starts; a funded call settles at one
    /// base rate. The model's id.
    #[error("this conversation is past {0}'s standard price, so compact or switch model")]
    PastStandardPrice(String),
    /// The AI gateway's own balance is spent (it answers 402
    /// `insufficient_funds` to every call): an outage on our side, never the
    /// person's chat size or credit.
    #[error("AI is temporarily unavailable. Please try again in a few minutes.")]
    GatewayUnavailable,
    /// The AI gateway serves the model from none of the providers its
    /// catalog row pins (Vercel's "No available providers match the 'only'
    /// filter"): the row is stale and every call to the model fails until a
    /// migration repins it. The person picks another model meanwhile.
    #[error("the AI gateway no longer serves this model from its approved providers")]
    GatewayRouteUnserved,
    /// A billable call's model has no price, so it would run for free.
    #[error("model {0} has no price")]
    Unpriced(String),
}

/// The price key usage for `metered` at `speed` is recorded under: a whole
/// gateway id (`openrouter/...`, `vercel/...`), or the bare id with its speed
/// tier (`claude-opus-5-5:fast`).
impl MeteringError {
    /// The fixed kind analytics records for an attempt this error refused
    /// before anything was sent (`$ai_error`). Never the error's text.
    #[must_use]
    pub fn refusal_kind(&self) -> &'static str {
        match self {
            Self::PastStandardPrice(_) => "past_standard_price",
            Self::GatewayUnavailable => "gateway_unavailable",
            Self::GatewayRouteUnserved => "gateway_route_unserved",
            Self::Unsupported | Self::Unpriced(_) => "model_unsupported",
            Self::Financial(FinancialError::InsufficientCredit) => "no_credit",
            Self::Financial(FinancialError::SpendLimitReached) => "limit_reached",
            Self::Financial(_) => "financial_refused",
            Self::Replayed | Self::Stopped | Self::AttributionMismatch => "engine_refused",
        }
    }
}

impl MeteringContext {
    /// Record an attempt on `provider`/`model` that `error` refused before
    /// anything was sent, as a failed `$ai_generation` with no usage. Only
    /// observes: billing has already settled the refusal (or never began it).
    pub(crate) fn observe_refusal(
        &self,
        provider: &str,
        model: &str,
        error: &MeteringError,
        latency: std::time::Duration,
    ) {
        observe_generation(|| GenerationRecord {
            user: self.usage.user.clone(),
            feature: self.usage.feature,
            label: self.analytics_label,
            agent_session_id: self.usage.agent_session_id.map(|id| id.to_string()),
            agent_turn_id: self.usage.agent_turn_id.map(|id| id.to_string()),
            run_id: self.run_id.as_uuid().to_string(),
            invocation_id: InvocationId::new().as_uuid().to_string(),
            provider: provider.to_owned(),
            model: model.to_owned(),
            outcome: ProviderOutcome::Failed,
            usage: UsageEvidence::Missing(UnresolvedReason::UsageNotReported),
            latency,
            http_status: None,
            streamed: false,
            priced_cost_usd: None,
            gateway_cost_usd: None,
            funded: self.activated(),
            refusal: Some(error.refusal_kind()),
        });
    }
}

/// A `:long` tier is chosen from the call's own usage afterwards; its base
/// key is what admission checks.
pub(crate) fn price_key(metered: &str, speed: ModelSpeed) -> String {
    if is_gateway_metered(metered) {
        return metered.to_owned();
    }
    let bare = ai_usage::normalize_model_id(metered);
    match speed {
        ModelSpeed::Standard => bare.to_owned(),
        ModelSpeed::Priority => format!("{bare}:priority"),
        ModelSpeed::Fast => format!("{bare}:fast"),
        ModelSpeed::Ultrafast => format!("{bare}:ultrafast"),
    }
}

/// Refuse a call whose price key has no price, before anything is sent:
/// unpriced usage is never charged. Only calls an agent's own API key pays
/// for are not checked.
pub(crate) fn require_price(
    recorder: &dyn UsageRecorder,
    usage: &UsageContext,
    metered: &str,
    speed: ModelSpeed,
) -> Result<(), MeteringError> {
    // Every feature is checked, background ones included: no AI runs on our
    // keys uncharged. Only usage an agent's own API key pays for is exempt.
    if usage.agent_api_key_id.is_some() {
        return Ok(());
    }
    let key = price_key(metered, speed);
    if recorder.has_price(&key) {
        return Ok(());
    }
    tracing::error!(price_key = %key, feature = %usage.feature, "billable AI call refused: its model has no price");
    Err(MeteringError::Unpriced(key))
}

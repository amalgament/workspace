//! One product-analytics record per provider attempt, in PostHog's LLM
//! analytics shape (`$ai_generation`).
//!
//! Every model call a metered client makes, funded or observed, finishes its
//! attempt in exactly one place ([`super::metering`]'s `Attempt::finish`).
//! That is where a record is built and handed to the observer the host
//! installed, so in-app agent turns, sandbox coder calls through the metered
//! proxy and internal overhead calls (titles, summaries) are all covered.
//!
//! A record holds counts, timings, ids and outcome only. It has no field for
//! a prompt, an input, an output or a tool argument, so none can be sent:
//! the zero-data-retention promise depends on that.

#[cfg(test)]
mod test;

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use ai_usage::AiFeature;
use ai_usage::financial::{ProviderOutcome, UnresolvedReason, UsageEvidence};
use macro_user_id::user_id::MacroUserIdStr;
use serde_json::{Map, Value, json};

/// Feature label for sandboxed coding agents' calls through the metered proxy.
/// They are charged as [`AiFeature::AgentSession`]; this tells them apart.
pub const CODER_LABEL: &str = "coder";

/// One finished provider attempt.
#[derive(Debug, Clone, PartialEq)]
pub struct GenerationRecord {
    /// The person the call ran for (the system user for background work).
    pub user: MacroUserIdStr<'static>,
    /// The feature the call was attributed to.
    pub feature: AiFeature,
    /// A finer label the host set on the scope ([`CODER_LABEL`]), if any.
    pub label: Option<&'static str>,
    /// The agent session the call belongs to, if any.
    pub agent_session_id: Option<String>,
    /// The session turn the call served, when its caller named one (a
    /// runtime's requests through the metered proxy, several per turn).
    pub agent_turn_id: Option<String>,
    /// The logical run (one turn or one job).
    pub run_id: String,
    /// This provider execution.
    pub invocation_id: String,
    /// The metered provider (`anthropic`, `vercel`, ...).
    pub provider: String,
    /// The wire model id.
    pub model: String,
    /// How the provider execution ended.
    pub outcome: ProviderOutcome,
    /// Reported token counters, or why there are none.
    pub usage: UsageEvidence,
    /// From the attempt's admission to its end.
    pub latency: Duration,
    /// The provider's HTTP status, when a response arrived.
    pub http_status: Option<u16>,
    /// Whether the response streamed.
    pub streamed: bool,
    /// Our journal's price for the call (public provider rates), in USD.
    pub priced_cost_usd: Option<f64>,
    /// The cost the gateway reported for the call, in USD.
    pub gateway_cost_usd: Option<f64>,
    /// Whether the call was a funded (charged) run.
    pub funded: bool,
    /// Why the attempt was refused before anything was sent, as a fixed
    /// kind ([`super::metering::MeteringError::refusal_kind`]); `None` for
    /// a call that went out.
    pub refusal: Option<&'static str>,
}

impl GenerationRecord {
    /// The `feature` value analytics groups by: the scope's label, or a short
    /// name for the attributed feature.
    pub fn feature_label(&self) -> String {
        if let Some(label) = self.label {
            return label.to_owned();
        }
        match self.feature {
            AiFeature::AgentSession | AiFeature::NonBillableAgentSession => {
                "agent_session".to_owned()
            }
            AiFeature::ChatRename => "rename".to_owned(),
            AiFeature::AgentActivitySummary => "summary".to_owned(),
            other => other.to_string(),
        }
    }

    /// Whether the call failed: the provider said so, or answered with an
    /// error status.
    pub fn is_error(&self) -> bool {
        self.refusal.is_some()
            || self.outcome != ProviderOutcome::Succeeded
            || self.http_status.is_some_and(|s| s >= 400)
    }

    /// A fixed error class, never provider text (an error body can echo the
    /// prompt).
    pub fn error_class(&self) -> Option<String> {
        if let Some(kind) = self.refusal {
            return Some(kind.to_owned());
        }
        if let Some(status) = self.http_status.filter(|status| *status >= 400) {
            return Some(format!("http_{status}"));
        }
        match self.outcome {
            ProviderOutcome::Succeeded => None,
            ProviderOutcome::Failed => Some("provider_failed".to_owned()),
            ProviderOutcome::Cancelled => Some("cancelled".to_owned()),
            ProviderOutcome::Unknown => Some("interrupted".to_owned()),
        }
    }

    /// The `$ai_generation` event properties, without identity or groups
    /// (the host adds those).
    pub fn properties(&self) -> Map<String, Value> {
        let mut properties = Map::new();
        let mut put = |key: &str, value: Value| {
            properties.insert(key.to_owned(), value);
        };
        put("$ai_provider", json!(self.provider));
        put("$ai_model", json!(self.model));
        put(
            "$ai_trace_id",
            json!(self.agent_session_id.as_ref().unwrap_or(&self.run_id)),
        );
        put("$ai_span_id", json!(self.invocation_id));
        put("$ai_span_name", json!(self.feature_label()));
        put("$ai_latency", json!(self.latency.as_secs_f64()));
        put("$ai_stream", json!(self.streamed));
        put("$ai_is_error", json!(self.is_error()));
        if let Some(status) = self.http_status {
            put("$ai_http_status", json!(status));
        }
        if let Some(class) = self.error_class() {
            put("$ai_error", json!(class));
        }
        match self.usage {
            UsageEvidence::Reported(tokens) => {
                put("$ai_input_tokens", json!(tokens.input()));
                put(
                    "$ai_output_tokens",
                    json!(tokens.output().saturating_add(tokens.reasoning())),
                );
                put("$ai_reasoning_tokens", json!(tokens.reasoning()));
                put("$ai_cache_read_input_tokens", json!(tokens.cache_read()));
                put(
                    "$ai_cache_creation_input_tokens",
                    json!(tokens.cache_write()),
                );
                put("usage_reported", json!(true));
            }
            UsageEvidence::Missing(reason) => {
                put("usage_reported", json!(false));
                put("usage_missing_reason", json!(missing_reason(reason)));
            }
        }
        // The gateway's figure is what we pay; our journal price is the
        // fallback when the call did not go through a gateway.
        let cost = self
            .gateway_cost_usd
            .map(|cost| (cost, "gateway"))
            .or(self.priced_cost_usd.map(|cost| (cost, "rate")));
        if let Some((cost, source)) = cost {
            put("$ai_total_cost_usd", json!(cost));
            put("cost_source", json!(source));
        }
        if let Some(priced) = self.priced_cost_usd {
            put("priced_cost_usd", json!(priced));
        }
        put("feature", json!(self.feature_label()));
        put("ai_feature", json!(self.feature.to_string()));
        if let Some(session) = &self.agent_session_id {
            put("agent_session_id", json!(session));
        }
        if let Some(turn) = &self.agent_turn_id {
            put("agent_turn_id", json!(turn));
        }
        put("provider_outcome", json!(outcome_name(self.outcome)));
        put("funded", json!(self.funded));
        if self.refusal.is_some() {
            put("sent", json!(false));
        }
        properties
    }
}

fn missing_reason(reason: UnresolvedReason) -> &'static str {
    match reason {
        UnresolvedReason::UsageNotReported => "not_reported",
        UnresolvedReason::Interrupted => "interrupted",
        UnresolvedReason::UnsupportedDimensions => "unsupported_dimensions",
    }
}

fn outcome_name(outcome: ProviderOutcome) -> &'static str {
    match outcome {
        ProviderOutcome::Succeeded => "succeeded",
        ProviderOutcome::Failed => "failed",
        ProviderOutcome::Cancelled => "cancelled",
        ProviderOutcome::Unknown => "unknown",
    }
}

/// Receives each finished attempt. Must return at once and never fail the
/// call: it runs on the attempt's settlement task.
pub trait GenerationObserver: Send + Sync {
    /// Record one finished attempt.
    fn observe(&self, record: GenerationRecord);
}

static OBSERVER: OnceLock<Arc<dyn GenerationObserver>> = OnceLock::new();

/// Install the process's observer, once at startup. Returns `false` when one
/// was already installed (the first one stays).
pub fn install_generation_observer(observer: Arc<dyn GenerationObserver>) -> bool {
    OBSERVER.set(observer).is_ok()
}

/// Hand a record to the installed observer; builds it only when one is.
pub(crate) fn observe_generation(record: impl FnOnce() -> GenerationRecord) {
    if let Some(observer) = OBSERVER.get() {
        observer.observe(record());
    }
}

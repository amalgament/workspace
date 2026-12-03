//! Per-provider-call pricing for speed tiers and long-context requests.

use super::{MeteringError, ModelSpeed};
use crate::model::gateway::is_gateway_metered;
use ai_usage::financial::{ProviderModel, UsageEvidence};
use ai_usage::{UsageAmount, UsageContext, UsageRecorder};
use serde_json::Value;
use std::sync::Arc;

#[derive(Clone)]
pub(super) struct PerCallUsage {
    recorder: Arc<dyn UsageRecorder>,
    usage: UsageContext,
    model: String,
    requested: ModelSpeed,
}

impl PerCallUsage {
    pub(super) fn new(
        recorder: Arc<dyn UsageRecorder>,
        usage: UsageContext,
        model: &str,
        requested: ModelSpeed,
    ) -> Self {
        Self {
            recorder,
            usage,
            model: model.to_owned(),
            requested,
        }
    }

    pub(super) fn matches(&self, model: &ProviderModel, body: &Value) -> bool {
        self.model == format!("{}/{}", model.provider(), model.model())
            && match self.requested {
                ModelSpeed::Standard => {
                    body.get("speed").is_none()
                        && body
                            .get("service_tier")
                            .is_none_or(|tier| tier == "default")
                }
                ModelSpeed::Priority => body
                    .get("service_tier")
                    .is_some_and(|tier| tier == "priority"),
                ModelSpeed::Fast => body.get("speed").is_some_and(|speed| speed == "fast"),
                ModelSpeed::Ultrafast => body
                    .get("service_tier")
                    .is_some_and(|tier| tier == "ultrafast"),
            }
    }

    #[cfg(test)]
    pub(super) fn record(
        &self,
        evidence: UsageEvidence,
        delivered: Option<&str>,
    ) -> Result<(), MeteringError> {
        self.record_reported(evidence, delivered, None)
    }

    /// Record one call, with the cost a gateway reported for it (USD), which
    /// `ai_usage` logs against its own price and never bills from.
    pub(super) fn record_reported(
        &self,
        evidence: UsageEvidence,
        delivered: Option<&str>,
        gateway_cost_usd: Option<f64>,
    ) -> Result<(), MeteringError> {
        let UsageEvidence::Reported(tokens) = evidence else {
            return Ok(());
        };
        let speed = match delivered {
            Some("default" | "standard") => ModelSpeed::Standard,
            Some("fast") if self.model.starts_with("anthropic/") => ModelSpeed::Fast,
            // OpenAI renamed priority processing to Fast mode and reports either name.
            Some("priority" | "fast") if self.model.starts_with("openai/") => ModelSpeed::Priority,
            Some("ultrafast") if self.model.starts_with("openai/") => ModelSpeed::Ultrafast,
            None if self.requested == ModelSpeed::Standard => ModelSpeed::Standard,
            _ => {
                tracing::error!(model = %self.model, "provider did not report a supported billing speed");
                return Err(MeteringError::Unsupported);
            }
        };
        if !speed.billable(&self.model) {
            return Err(MeteringError::Unsupported);
        }
        // A gateway id is priced whole (`openrouter/` from the model catalog,
        // `vercel/` from `ai_gateway_catalog`), which applies its own long
        // tier; never strip it to a bare-name price row.
        let mut price_key = if is_gateway_metered(&self.model) {
            self.model.clone()
        } else {
            self.model
                .split_once('/')
                .ok_or(MeteringError::Unsupported)?
                .1
                .to_owned()
        };
        match speed {
            ModelSpeed::Standard => {}
            ModelSpeed::Priority => price_key.push_str(":priority"),
            ModelSpeed::Fast => price_key.push_str(":fast"),
            ModelSpeed::Ultrafast => price_key.push_str(":ultrafast"),
        }
        // OpenAI's threshold uses inclusive prompt tokens, per call, not the sum
        // of all prompts in a tool loop. Reasoning is billed as output once.
        if self.model.starts_with("openai/")
            && tokens
                .input()
                .saturating_add(tokens.cache_read())
                .saturating_add(tokens.cache_write())
                > 272_000
        {
            price_key.push_str(":long");
        }
        self.recorder.record(
            self.usage
                .clone()
                .into_event(
                    price_key,
                    UsageAmount::Tokens {
                        input: tokens.input(),
                        output: tokens.output() + tokens.reasoning(),
                        cache_read: tokens.cache_read(),
                        cache_write: tokens.cache_write(),
                    },
                )
                .with_gateway_cost(gateway_cost_usd),
        );
        Ok(())
    }
}

#[cfg(test)]
mod test;

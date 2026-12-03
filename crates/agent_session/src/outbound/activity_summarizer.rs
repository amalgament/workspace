//! Activity summaries: the live status line over a running session's tool
//! calls, on a small, fast Claude model.
//!
//! A failed or rate-limited call degrades to no line: viewers keep the label
//! their client derives from the fold itself, and the next call retries.

use crate::domain::activity_summary::{ActivityDigest, ActivitySummarizer};
use agent::{Message, complete_with_history_and_params};
use ai_usage::{UsageContext, UsageRecorder};
use std::sync::Arc;

/// Small, fast and cheap: the line is polled about every 16 seconds while a
/// session runs. Sent with no reasoning setting, which this call has no use
/// for and the gateway flags as unexpected.
pub(crate) const ACTIVITY_SUMMARY_MODEL: &str = "anthropic/claude-haiku-5-5";
const ACTIVITY_SUMMARY_SYSTEM_PROMPT: &str = include_str!("activity_summarizer_prompt.md");
/// Longest line kept, in characters; the prompt asks for far less.
const MAX_SUMMARY_CHARS: usize = 60;

/// Summarizes with [`ACTIVITY_SUMMARY_MODEL`], recording usage through `recorder`.
///
/// The call is platform overhead (`AiFeature::AgentActivitySummary`, see
/// [`ai_usage::PLATFORM_OVERHEAD_AI_FEATURES`]): it runs unfunded where AI
/// is prepaid, and its usage is recorded but never charged to the owner.
#[derive(Clone)]
pub struct ModelActivitySummarizer {
    recorder: Arc<dyn UsageRecorder>,
}

impl ModelActivitySummarizer {
    /// Build a summarizer that records model usage through `recorder`.
    #[must_use]
    pub fn new(recorder: Arc<dyn UsageRecorder>) -> Self {
        Self { recorder }
    }
}

impl ActivitySummarizer for ModelActivitySummarizer {
    #[tracing::instrument(
        name = "agent.session.activity_summary.complete",
        skip_all,
        err,
        fields(gen_ai.request.model = ACTIVITY_SUMMARY_MODEL)
    )]
    async fn summarize(
        &self,
        usage: UsageContext,
        previous: Option<&str>,
        digest: &ActivityDigest,
    ) -> Result<Option<String>, rootcause::Report> {
        let input = serde_json::json!({
            "previous": previous,
            "steps": digest.steps,
        });
        let response = complete_with_history_and_params(
            ACTIVITY_SUMMARY_MODEL,
            ACTIVITY_SUMMARY_SYSTEM_PROMPT,
            vec![Message::user(input.to_string())],
            Some(summary_params()),
            self.recorder.as_ref(),
            usage,
        )
        .await
        .map_err(|error| rootcause::report!(error))?;
        Ok(clean_summary(&response))
    }
}

/// The call's settings: deterministic and a few tokens long, with no
/// reasoning field.
fn summary_params() -> serde_json::Value {
    serde_json::json!({
        "temperature": 0,
        "max_tokens": 24,
    })
}

fn clean_summary(raw: &str) -> Option<String> {
    let line = raw.lines().find(|line| !line.trim().is_empty())?;
    let line = line.trim().trim_matches(['"', '\'']).trim();
    // The line is a status, not a tally: a trailing count the model adds goes.
    let line = lazy_regex::regex_replace!(r"\s*\(\d+\)\s*(…|\.\.\.)?$", line, "$1");
    if !line.chars().any(char::is_alphanumeric) {
        return None;
    }

    Some(line.chars().take(MAX_SUMMARY_CHARS).collect())
}

#[cfg(test)]
mod test;

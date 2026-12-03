//! `$ai_generation` events: the agent crate's per-attempt records, captured
//! as the person the call ran for.

#[cfg(test)]
mod test;

use agent::{GenerationObserver, GenerationRecord};

use super::{ServerAnalytics, Subject};

/// PostHog's LLM analytics event.
pub const AI_GENERATION: &str = "$ai_generation";

/// Captures every finished model attempt in this process.
pub struct PostHogGenerations(pub ServerAnalytics);

impl GenerationObserver for PostHogGenerations {
    fn observe(&self, record: GenerationRecord) {
        let properties = record.properties();
        self.0
            .capture(Subject::User(record.user), AI_GENERATION, properties);
    }
}

/// Send every model attempt this process makes to PostHog, when capture is
/// on. Call once at startup.
pub fn install(analytics: &ServerAnalytics) {
    if !analytics.is_enabled() {
        return;
    }
    if !agent::install_generation_observer(std::sync::Arc::new(PostHogGenerations(
        analytics.clone(),
    ))) {
        tracing::warn!("a generation observer was already installed");
    }
}

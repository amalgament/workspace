//! The one System One decision model behind every Jev use in this process.
//!
//! Owner decision (2026-11-20): TypeSafe's Jev when `TYPESAFE_API_KEY`
//! is set, otherwise Cloudflare Workers AI's Clef Flash when
//! `CLOUDFLARE_ACCOUNT_ID` and `CLOUDFLARE_API_TOKEN` are both set, otherwise
//! none and every Jev-backed feature stays off. The memory privacy review
//! (`ai_tools`), named decisions (skills and documentation selection, Auto
//! model choice), Auto mode choice, retitle checks, routine conditions and
//! trigger classification all take it from [`jev::outbound::SystemOneJev::shared`].
//! Under prepaid, routine conditions and a person's own decisions are the
//! customer's work and run on the fast model as funded runs instead
//! (`jev::outbound::ChargedClassifier`): these providers cannot be held or
//! charged.

use std::sync::Arc;

use anyhow::Context;
use jev::{domain::JevClassifier, outbound::SystemOneJev};

#[cfg(test)]
mod test;

/// The process's provider; `None` when no System One credential is set.
pub(crate) fn provider() -> anyhow::Result<Option<SystemOneJev>> {
    SystemOneJev::shared().context("failed to configure the System One decision model")
}

/// A metered classifier on the process's provider.
pub(crate) fn classifier(
    recorder: Arc<dyn ai_usage::UsageRecorder>,
) -> anyhow::Result<Option<JevClassifier<SystemOneJev>>> {
    Ok(provider()?.map(|provider| JevClassifier::new(provider, recorder)))
}

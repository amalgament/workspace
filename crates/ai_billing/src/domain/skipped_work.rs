//! AI work the product skipped because the payer could not pay for it.
//!
//! Background features (a call summary, the weekly profile, a chat title)
//! start without anyone asking, so a refusal must stay quiet and cheap: the
//! work is skipped, the refusal is remembered for a short while so a burst of
//! background work asks billing once, and each skipped item is counted so the
//! app can show what AI would have done.

use super::{AdmissionFuture, AiAdmissionError, AiAdmissionService};
use ai_usage::AiFeature;
use chrono::NaiveDate;
use macro_user_id::user_id::MacroUserIdStr;
use std::{
    collections::{BTreeMap, HashMap},
    future::Future,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

#[cfg(test)]
mod test;

/// How long a refusal of background work is reused before billing is asked again.
pub const BACKGROUND_REFUSAL_TTL: Duration = Duration::from_secs(60);
/// Remembered refusals above which expired ones are dropped.
const MAX_REMEMBERED_REFUSALS: usize = 4_096;

/// Whether the product starts this work on its own, without a person asking
/// for it at that moment.
pub const fn is_background(feature: AiFeature) -> bool {
    match feature {
        AiFeature::Memory
        | AiFeature::AiProjection
        | AiFeature::CallSummary
        | AiFeature::ChatRename
        | AiFeature::AgentModeChoice
        // Upstream's live status line over a running session: started by the
        // product, like the chat rename.
        | AiFeature::AgentActivitySummary
        | AiFeature::EmailFocus
        // Upstream: a session its opener marked as background work.
        | AiFeature::NonBillableAgentSession
        // Per-turn Jev routing the product runs on its own: SDK
        // documentation, skills, and the Auto model.
        | AiFeature::AgentDocumentationSelection
        | AiFeature::SkillSelection
        | AiFeature::AutoModelChoice
        | AiFeature::TaskDedup => true,
        AiFeature::Chat
        | AiFeature::Automation
        | AiFeature::DynamicCompletionsApi
        | AiFeature::ChannelBot
        | AiFeature::AiEditing
        | AiFeature::Import
        | AiFeature::AgentSession
        | AiFeature::AgentRepositoryChoice
        | AiFeature::Dictation
        // The review of a memory edit a person made; nobody admits under
        // it (memory work is admitted as `Memory`).
        | AiFeature::MemoryPrivacyReview
        // Upstream: a search or fetch an agent or program asked for.
        | AiFeature::WebSearch
        | AiFeature::ImageGeneration => false,
    }
}

/// Whether a refusal of this feature is counted for the app to show: the
/// background features, and dictation, which shows its own refusal.
pub const fn is_counted_when_skipped(feature: AiFeature) -> bool {
    is_background(feature) || matches!(feature, AiFeature::Dictation)
}

/// Features whose skips belong to the whole organization (any member's call
/// or task), not only to the person who would have paid. The rest are
/// personal (a person's mail, chats, profile) and shown only to them.
pub const TEAM_SHARED_SKIPS: [AiFeature; 3] = [
    AiFeature::CallSummary,
    AiFeature::AiProjection,
    AiFeature::TaskDedup,
];

/// Storage for skipped-work counts, per user, feature and day.
pub trait SkippedWorkLog: Send + Sync + 'static {
    /// Count one skipped item for `user` today.
    fn record(
        &self,
        user: &MacroUserIdStr<'_>,
        feature: AiFeature,
    ) -> impl Future<Output = Result<(), rootcause::Report>> + Send;

    /// Skipped items since `since` (inclusive) that `viewer` may see: their
    /// own, plus, for [`is_shared_with_team`] features, their team's.
    fn counts(
        &self,
        viewer: &MacroUserIdStr<'_>,
        since: NaiveDate,
    ) -> impl Future<Output = Result<BTreeMap<AiFeature, i64>, rootcause::Report>> + Send;
}

/// Admission that remembers refusals of background work for
/// [`BACKGROUND_REFUSAL_TTL`] and counts every skipped item.
///
/// A remembered refusal answers background work without asking billing, so
/// email classification or a burst of titles cannot flood the credit check.
/// Work a person asks for always asks billing, and its success forgets the
/// remembered refusal, so buying credits takes effect at once.
pub struct SkippedWorkAdmission<L> {
    inner: Arc<dyn AiAdmissionService>,
    log: L,
    ttl: Duration,
    refusals: Mutex<HashMap<String, (Instant, AiAdmissionError)>>,
}

impl<L: SkippedWorkLog> SkippedWorkAdmission<L> {
    /// Wrap `inner`, remembering background refusals for `ttl`.
    pub fn new(inner: Arc<dyn AiAdmissionService>, log: L, ttl: Duration) -> Self {
        Self {
            inner,
            log,
            ttl,
            refusals: Mutex::new(HashMap::new()),
        }
    }

    fn remembered(&self, user: &str) -> Option<AiAdmissionError> {
        let refusals = self.refusals.lock().unwrap_or_else(PoisonError::into_inner);
        refusals
            .get(user)
            .filter(|(at, _)| at.elapsed() < self.ttl)
            .map(|(_, error)| *error)
    }

    fn remember(&self, user: &str, error: AiAdmissionError) {
        let mut refusals = self.refusals.lock().unwrap_or_else(PoisonError::into_inner);
        if refusals.len() >= MAX_REMEMBERED_REFUSALS {
            refusals.retain(|_, (at, _)| at.elapsed() < self.ttl);
        }
        refusals.insert(user.to_owned(), (Instant::now(), error));
    }

    fn forget(&self, user: &str) {
        self.refusals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(user);
    }

    async fn count(&self, user: &MacroUserIdStr<'_>, feature: AiFeature, error: AiAdmissionError) {
        // Only refusals for money are skips worth showing; an outage or an
        // ended session is not.
        if !error.wants_payment() || !is_counted_when_skipped(feature) {
            return;
        }
        if let Err(error) = self.log.record(user, feature).await {
            tracing::warn!(error = ?error, %feature, "failed to count skipped AI work");
        }
    }
}

impl<L: SkippedWorkLog> AiAdmissionService for SkippedWorkAdmission<L> {
    fn admit<'a>(
        &'a self,
        user: &'a MacroUserIdStr<'_>,
        feature: AiFeature,
    ) -> AdmissionFuture<'a> {
        Box::pin(async move {
            let background = is_background(feature);
            if background && let Some(error) = self.remembered(user.as_ref()) {
                tracing::debug!(%feature, code = error.code(), "skipping background AI work");
                self.count(user, feature, error).await;
                return Err(error);
            }
            match self.inner.admit(user, feature).await {
                Ok(()) => {
                    self.forget(user.as_ref());
                    Ok(())
                }
                Err(error) => {
                    if background {
                        tracing::debug!(%feature, code = error.code(), "skipping background AI work");
                        self.remember(user.as_ref(), error);
                    }
                    self.count(user, feature, error).await;
                    Err(error)
                }
            }
        })
    }
}

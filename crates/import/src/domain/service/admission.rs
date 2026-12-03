//! Admission belongs at AI boundaries, not at deterministic import claims.

use super::ImportServiceImpl;
use crate::domain::ports::SlackWorkspaceSource;
use ai_billing::{AiAdmissionError, AiAdmissionService};
use ai_usage::AiFeature;
use macro_user_id::user_id::MacroUserIdStr;
use std::sync::Arc;

impl<R, S, C, W: SlackWorkspaceSource, N: Send + Sync + 'static> ImportServiceImpl<R, S, C, W, N> {
    /// Attach configured shared admission. Production hosts must supply this;
    /// the source-compatible constructor defaults to disabled enforcement.
    pub fn with_admission(mut self, admission: Arc<dyn AiAdmissionService>) -> Self {
        self.admission = admission;
        self
    }

    /// Fund the import's model work through `funding`: each triage batch
    /// (Notion and trackers) and each Notion fallback session is one funded
    /// run charged to the person importing. Under prepaid, without it, that
    /// work is refused.
    pub fn with_ai_funding(mut self, funding: Option<Arc<dyn agent::FundedRuns>>) -> Self {
        self.decision = Arc::new(super::notion_workspace::triage::ModelTriage {
            recorder: self.recorder.clone(),
            model: super::NOTION_IMPORT_MODEL,
            funding: funding.clone(),
        });
        self.funding = funding;
        self
    }

    pub(super) async fn admit_ai(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> std::result::Result<(), AiAdmissionError> {
        self.admission.admit(user, AiFeature::Import).await
    }
}

/// Persist stable, sanitized admission codes in existing row error fields.
/// Unavailability is retryable; exhaustion requires a quota/policy change.
/// A model call refused for want of credit is told in plain words.
pub(super) fn failure_reason(error: &anyhow::Error) -> String {
    match error.downcast_ref::<AiAdmissionError>() {
        Some(error) => format!("{}: {error}", error.code()),
        None => match agent::turn_failure_hint(&format!("{error:#}")) {
            Some(
                hint @ (agent::TurnFailureHint::NoCredit | agent::TurnFailureHint::LimitReached),
            ) => hint.message().to_owned(),
            _ => error.to_string(),
        },
    }
}

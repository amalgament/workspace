//! Admission for users whose workspace team is linked to a platform
//! organization: the organization's platform credits, not the workspace
//! allowance, decide whether billable AI work may start.

use super::{AdmissionFuture, AiAdmissionError, AiAdmissionService, DenyReason};
use ai_usage::{AiFeature, AiUsageEnforcement, SYSTEM_USER_ID};
use macro_user_id::user_id::MacroUserIdStr;
use std::{future::Future, sync::Arc};

#[cfg(test)]
mod test;

/// The platform's answer for one user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformCreditAnswer {
    /// The user is outside the platform bridge; workspace rules apply.
    NotLinked,
    /// The organization may spend.
    Allowed,
    /// The organization's balance is at or below the platform's floor.
    NoCredit,
    /// A spend limit on the organization is exhausted.
    LimitReached,
    /// The platform no longer reports the person's membership or support
    /// session: signed out there, a support sign-in past its window, or
    /// removed.
    NotMember,
    /// A support seat whose person is not unlimited staff: no AI budget.
    SupportNoBudget,
    /// The platform admits AI only through per-attempt prepaid holds.
    PrepaidRequired,
}

/// The platform could not answer.
#[derive(Debug, thiserror::Error)]
#[error("platform credits could not be checked")]
pub struct PlatformCreditsUnavailable;

/// Asks whether a user's linked platform organization may spend.
pub trait PlatformCreditSource: Send + Sync + 'static {
    /// The platform's answer for `user`.
    fn check(
        &self,
        user: &MacroUserIdStr<'_>,
    ) -> impl Future<Output = Result<PlatformCreditAnswer, PlatformCreditsUnavailable>> + Send;
}

/// Platform credits in front of an existing admission. Billable work of a
/// linked user is decided by the platform alone; an unreachable platform
/// refuses it (no AI is spent unbilled). In every-feature mode an unlinked
/// user is refused too. Other unlinked users and uncounted work use the
/// wrapped admission.
pub struct PlatformCreditsAdmission<C> {
    inner: Arc<dyn AiAdmissionService>,
    credits: C,
    enforcement: AiUsageEnforcement,
}

impl<C: PlatformCreditSource> PlatformCreditsAdmission<C> {
    /// Wrap `inner` with the same enforcement policy it was composed with.
    pub fn new(
        inner: Arc<dyn AiAdmissionService>,
        credits: C,
        enforcement: AiUsageEnforcement,
    ) -> Self {
        Self {
            inner,
            credits,
            enforcement,
        }
    }
}

impl<C: PlatformCreditSource> AiAdmissionService for PlatformCreditsAdmission<C> {
    fn admit<'a>(
        &'a self,
        user: &'a MacroUserIdStr<'_>,
        feature: AiFeature,
    ) -> AdmissionFuture<'a> {
        if self.enforcement == AiUsageEnforcement::EveryFeature && user == &*SYSTEM_USER_ID {
            return Box::pin(async {
                Err(AiAdmissionError::Denied(DenyReason::PlatformNotLinked))
            });
        }
        // Only work that would be counted (and so charged) asks the platform.
        if !self.enforcement.should_count(user, feature) {
            return self.inner.admit(user, feature);
        }
        // Only a lack of credit is `AllowanceExhausted`, the one refusal that
        // offers to buy credits; every other refusal names its own cause.
        Box::pin(async move {
            match self.credits.check(user).await {
                Ok(PlatformCreditAnswer::NotLinked)
                    if self.enforcement == AiUsageEnforcement::EveryFeature =>
                {
                    Err(AiAdmissionError::Denied(DenyReason::PlatformNotLinked))
                }
                Ok(PlatformCreditAnswer::NotLinked) => self.inner.admit(user, feature).await,
                Ok(PlatformCreditAnswer::Allowed) => Ok(()),
                Ok(PlatformCreditAnswer::NoCredit) => {
                    Err(AiAdmissionError::Denied(DenyReason::AllowanceExhausted))
                }
                Ok(PlatformCreditAnswer::NotMember) => {
                    Err(AiAdmissionError::Denied(DenyReason::SessionEnded))
                }
                Ok(PlatformCreditAnswer::SupportNoBudget) => {
                    Err(AiAdmissionError::Denied(DenyReason::SupportNoBudget))
                }
                Ok(PlatformCreditAnswer::LimitReached) => {
                    Err(AiAdmissionError::Denied(DenyReason::OverageLimitReached))
                }
                // Prepaid platform: the hold reserved before each provider
                // attempt decides, and the metered transport refuses any
                // attempt without one, so admission does not refuse here.
                Ok(PlatformCreditAnswer::PrepaidRequired)
                    if self.enforcement == AiUsageEnforcement::EveryFeature =>
                {
                    Ok(())
                }
                Ok(PlatformCreditAnswer::PrepaidRequired) => {
                    tracing::error!(
                        "the platform requires prepaid AI but this host does not fund attempts; refusing AI work"
                    );
                    Err(AiAdmissionError::Unavailable)
                }
                Err(error) => {
                    tracing::warn!(error = ?error, "platform credit check failed; refusing AI work");
                    Err(AiAdmissionError::Unavailable)
                }
            }
        })
    }
}

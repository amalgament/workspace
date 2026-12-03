//! Platform credit checks through the authentication service, which holds
//! the platform bridge key.

use crate::domain::{PlatformCreditAnswer, PlatformCreditSource, PlatformCreditsUnavailable};
use authentication_service_client::{
    AuthServiceClient,
    amalgament_credits::{PlatformCreditCheck, PlatformCreditDenial},
};
use macro_user_id::user_id::MacroUserIdStr;
use std::sync::Arc;

#[cfg(test)]
mod test;

/// [`PlatformCreditSource`] over the internal auth-service API. Any error,
/// including its 503 for an unreachable platform, is unavailability.
#[derive(Clone)]
pub struct HttpPlatformCredits {
    client: Arc<AuthServiceClient>,
}

impl HttpPlatformCredits {
    /// Wrap an internal auth-service client.
    pub fn new(client: Arc<AuthServiceClient>) -> Self {
        Self { client }
    }
}

impl PlatformCreditSource for HttpPlatformCredits {
    async fn check(
        &self,
        user: &MacroUserIdStr<'_>,
    ) -> Result<PlatformCreditAnswer, PlatformCreditsUnavailable> {
        let check = self
            .client
            .amalgament_credit_check(user.as_ref())
            .await
            .map_err(|_| PlatformCreditsUnavailable)?;
        Ok(match check {
            PlatformCreditCheck::NotLinked => PlatformCreditAnswer::NotLinked,
            PlatformCreditCheck::Allowed => PlatformCreditAnswer::Allowed,
            PlatformCreditCheck::Denied(PlatformCreditDenial::NoCredit) => {
                PlatformCreditAnswer::NoCredit
            }
            PlatformCreditCheck::Denied(PlatformCreditDenial::LimitReached) => {
                PlatformCreditAnswer::LimitReached
            }
            PlatformCreditCheck::Denied(PlatformCreditDenial::NotMember) => {
                PlatformCreditAnswer::NotMember
            }
            PlatformCreditCheck::Denied(PlatformCreditDenial::PrepaidRequired) => {
                PlatformCreditAnswer::PrepaidRequired
            }
            // Only charged agent and outside actions are answered this (the
            // platform does not charge them yet); an AI check names no such
            // purpose. Not a lack of credit, so refused as unavailable.
            PlatformCreditCheck::Denied(PlatformCreditDenial::NotChargedYet) => {
                tracing::error!("the platform answered not_charged_yet to an AI credit check");
                return Err(PlatformCreditsUnavailable);
            }
            // Listed staff past their own daily cap: shown as a spending
            // limit, not as the organization being out of credit.
            PlatformCreditCheck::Denied(PlatformCreditDenial::StaffLimitReached) => {
                PlatformCreditAnswer::LimitReached
            }
            // Support with no budget runs no AI.
            PlatformCreditCheck::Denied(PlatformCreditDenial::SupportNoBudget) => {
                PlatformCreditAnswer::SupportNoBudget
            }
        })
    }
}

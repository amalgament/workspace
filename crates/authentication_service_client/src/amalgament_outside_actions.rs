//! Admission of one outside action against its linked platform organization
//! (owner decision 2026-11-10): a call a job or an agent makes to an app
//! outside the workspace through our Composio or Pipedream account. Its free
//! daily allowance and daily cap are counted first, then the platform decides.
//! An admitted, charged action is finished with
//! [`AuthServiceClient::amalgament_finish_agent_action`], like an agent write.

use uuid::Uuid;

use crate::AuthServiceClient;
use crate::ai_billing::error_for_status;
use crate::error::{AuthServiceClientError, GenericErrorResponse};

/// Why an outside action is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutsideActionDenial {
    /// The organization has never bought credits, and the action reaches
    /// other people (or is not known to be self-only).
    PurchaseRequired,
    /// The organization has never bought credits, and today's self-only
    /// actions allowed before a purchase are used up.
    SelfOnlyLimitReached,
    /// Past the free allowance, and no owner has acknowledged the price.
    AcknowledgementRequired,
    /// The organization made its most outside actions for today (the day
    /// is UTC).
    DailyCapReached,
    /// The run made its most outside actions.
    RunCapReached,
    /// Unattended work (a routine, a trigger), and no owner has approved the
    /// price yet.
    UnattendedAwaitsApproval,
    /// The balance is at or below the platform's floor.
    NoCredit,
    /// The monthly spending limit has no room.
    LimitReached,
    /// The person is no longer a member, or the team is no longer linked.
    NotMember,
    /// Past the free allowance, and the platform does not charge outside
    /// actions yet.
    NotChargedYet,
    /// A support seat whose person is not unlimited staff: support has no
    /// budget for outside calls here. Not a lack of credit.
    SupportNoBudget,
}

/// The answer of `POST /internal/amalgament/outside-actions/admit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutsideActionAdmission {
    /// False when the user is outside the bridge: nothing is metered.
    pub linked: bool,
    pub allowed: bool,
    /// The charge to finish when the call ends; `None` when it was free.
    #[serde(default)]
    pub action_id: Option<Uuid>,
    /// Whether an owner has acknowledged today's price, whatever the answer.
    #[serde(default)]
    pub acknowledged: bool,
    #[serde(default)]
    pub reason: Option<OutsideActionDenial>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct AdmitRequest<'a> {
    user_id: &'a str,
    tool: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    run_id: Option<Uuid>,
    /// Unattended work: refused until an owner approves the price.
    require_acknowledgement: bool,
    /// A call to an app in the most expensive tier: never free, priced as a
    /// premium outside call. Sent only when set.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    premium: bool,
    /// A call that touches only the person's own data and contacts nobody
    /// (`ai_toolset::outside::reach`): a few a day are allowed before any
    /// purchase. Sent only when set.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    self_only: bool,
}

impl AuthServiceClient {
    /// Admit one outside action for `user_id` before it is sent. `run_id` is
    /// the run it belongs to, for the per-run limit. `self_only` says the
    /// call touches only the person's own data. An error means the service
    /// could not answer: the caller refuses the call.
    #[tracing::instrument(skip(self, user_id), err)]
    pub async fn amalgament_admit_outside_action(
        &self,
        user_id: &str,
        tool: &str,
        run_id: Option<Uuid>,
        require_acknowledgement: bool,
        premium: bool,
        self_only: bool,
    ) -> Result<OutsideActionAdmission, AuthServiceClientError> {
        let res = self
            .client
            .post(format!(
                "{}/internal/amalgament/outside-actions/admit",
                self.url
            ))
            .json(&AdmitRequest {
                user_id,
                tool,
                run_id,
                require_acknowledgement,
                premium,
                self_only,
            })
            .send()
            .await
            .map_err(|e| AuthServiceClientError::RequestBuildError {
                details: e.to_string(),
            })?;
        match res.status() {
            reqwest::StatusCode::OK => res.json().await.map_err(|e| {
                AuthServiceClientError::Generic(GenericErrorResponse {
                    message: e.to_string(),
                })
            }),
            _ => Err(error_for_status(res).await),
        }
    }
}

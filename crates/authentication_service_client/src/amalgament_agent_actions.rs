//! Admission of an agent's write over MCP against its linked platform
//! organization's credits: the free daily allowance first, then the
//! platform's credit check (owner decision 2026-11-06).

use uuid::Uuid;

use crate::AuthServiceClient;
use crate::ai_billing::error_for_status;
use crate::amalgament_credits::PlatformCreditDenial;
use crate::error::{AuthServiceClientError, GenericErrorResponse};

/// What one action asks for: write units (one write each), bulk units (10
/// records changed in one call, at least 1) and import units (1,000 records
/// imported, at least 1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentActionUnits {
    pub writes: i64,
    pub bulk_units: i64,
    pub import_units: i64,
}

/// The answer of `POST /internal/amalgament/agent-actions/admit`.
///
/// On the wire: `{"linked": false}`, `{"linked": true, "allowed": true,
/// "actionId": null | "<uuid>"}` or `{"linked": true, "allowed": false,
/// "reason": "no_credit"}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(into = "AdmitBody", try_from = "AdmitBody")]
pub enum AgentActionAdmission {
    NotLinked,
    /// `action` is the recorded charge to release if the tool fails; `None`
    /// when the free allowance covered it.
    Allowed {
        action: Option<Uuid>,
    },
    Denied(PlatformCreditDenial),
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct AdmitBody {
    linked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    allowed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    action_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<PlatformCreditDenial>,
}

impl From<AgentActionAdmission> for AdmitBody {
    fn from(admission: AgentActionAdmission) -> Self {
        match admission {
            AgentActionAdmission::NotLinked => Self {
                linked: false,
                allowed: None,
                action_id: None,
                reason: None,
            },
            AgentActionAdmission::Allowed { action } => Self {
                linked: true,
                allowed: Some(true),
                action_id: action,
                reason: None,
            },
            AgentActionAdmission::Denied(reason) => Self {
                linked: true,
                allowed: Some(false),
                action_id: None,
                reason: Some(reason),
            },
        }
    }
}

impl TryFrom<AdmitBody> for AgentActionAdmission {
    type Error = &'static str;

    fn try_from(body: AdmitBody) -> Result<Self, Self::Error> {
        match (body.linked, body.allowed, body.reason) {
            (false, None, None) => Ok(Self::NotLinked),
            (true, Some(true), None) => Ok(Self::Allowed {
                action: body.action_id,
            }),
            (true, Some(false), Some(reason)) => Ok(Self::Denied(reason)),
            _ => Err("inconsistent agent action admission"),
        }
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct AdmitRequest<'a> {
    user_id: &'a str,
    tool: &'a str,
    #[serde(flatten)]
    units: AgentActionUnits,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct FinishRequest<'a> {
    user_id: &'a str,
    action_id: Uuid,
    succeeded: bool,
}

impl AuthServiceClient {
    /// Admit one agent write. Any error, including the service's 503 when the
    /// platform cannot be reached, means refuse.
    #[tracing::instrument(skip(self, user_id), err)]
    pub async fn amalgament_admit_agent_action(
        &self,
        user_id: &str,
        tool: &str,
        units: AgentActionUnits,
    ) -> Result<AgentActionAdmission, AuthServiceClientError> {
        let res = self
            .client
            .post(format!(
                "{}/internal/amalgament/agent-actions/admit",
                self.url
            ))
            .json(&AdmitRequest {
                user_id,
                tool,
                units,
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

    /// Report how an admitted action's tool ended: a success is charged, a
    /// failure is not. An action no longer open (already batched, or not
    /// this user's) answers 404 as an error.
    #[tracing::instrument(skip(self, user_id), err)]
    pub async fn amalgament_finish_agent_action(
        &self,
        user_id: &str,
        action_id: Uuid,
        succeeded: bool,
    ) -> Result<(), AuthServiceClientError> {
        let res = self
            .client
            .post(format!(
                "{}/internal/amalgament/agent-actions/finish",
                self.url
            ))
            .json(&FinishRequest {
                user_id,
                action_id,
                succeeded,
            })
            .send()
            .await
            .map_err(|e| AuthServiceClientError::RequestBuildError {
                details: e.to_string(),
            })?;
        match res.status() {
            reqwest::StatusCode::OK | reqwest::StatusCode::NO_CONTENT => Ok(()),
            _ => Err(error_for_status(res).await),
        }
    }
}

//! Admission of one outside action (owner decision 2026-11-10), asked by
//! the harness before a job or an agent calls an app outside the workspace
//! through our Composio or Pipedream account. A charged action is finished
//! through the agent-action `finish` route.

use authentication_service_client::amalgament_credits::PlatformCreditDenial;
use authentication_service_client::amalgament_outside_actions::{
    OutsideActionAdmission, OutsideActionDenial,
};
use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use macro_authorization::{InternalOnly, MacroAuthorizationExtractor};
use macro_user_id::{cowlike::CowLike, user_id::MacroUserIdStr};

use crate::{
    api::context::{ApiContext, AuthorizationService},
    domain::amalgament::{
        agent_actions::{OutsideAdmission, OutsideCall},
        credits::OutsideDenial,
    },
    outbound::amalgament::PgAgentActionLedger,
};

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdmitRequest {
    user_id: String,
    tool: String,
    #[serde(default)]
    run_id: Option<uuid::Uuid>,
    #[serde(default)]
    require_acknowledgement: bool,
    /// A call to an app in the most expensive tier: never free, priced on
    /// its own.
    #[serde(default)]
    premium: bool,
    /// A call that touches only the person's own data and contacts nobody
    /// (`ai_toolset::outside::reach`, decided in the harness): a few a day
    /// are allowed before any purchase.
    #[serde(default)]
    self_only: bool,
}

fn denial(reason: OutsideDenial) -> OutsideActionDenial {
    match reason {
        OutsideDenial::PurchaseRequired => OutsideActionDenial::PurchaseRequired,
        OutsideDenial::SelfOnlyLimitReached => OutsideActionDenial::SelfOnlyLimitReached,
        OutsideDenial::AcknowledgementRequired => OutsideActionDenial::AcknowledgementRequired,
        OutsideDenial::DailyCapReached => OutsideActionDenial::DailyCapReached,
        OutsideDenial::RunCapReached => OutsideActionDenial::RunCapReached,
        OutsideDenial::UnattendedAwaitsApproval => OutsideActionDenial::UnattendedAwaitsApproval,
        OutsideDenial::Credit(PlatformCreditDenial::NoCredit) => OutsideActionDenial::NoCredit,
        OutsideDenial::Credit(PlatformCreditDenial::LimitReached) => {
            OutsideActionDenial::LimitReached
        }
        OutsideDenial::Credit(PlatformCreditDenial::NotMember) => OutsideActionDenial::NotMember,
        // Outside actions are checked as such; a platform answering this for
        // one is refusing it, so report no credit rather than run it.
        OutsideDenial::Credit(PlatformCreditDenial::PrepaidRequired) => {
            OutsideActionDenial::NoCredit
        }
        OutsideDenial::Credit(PlatformCreditDenial::NotChargedYet) => {
            OutsideActionDenial::NotChargedYet
        }
        // Only agent writes are answered this; refuse rather than run.
        OutsideDenial::Credit(PlatformCreditDenial::StaffLimitReached) => {
            OutsideActionDenial::DailyCapReached
        }
        // Support with no budget makes no outside call.
        OutsideDenial::Credit(PlatformCreditDenial::SupportNoBudget) => {
            OutsideActionDenial::SupportNoBudget
        }
    }
}

/// `{"linked": false, ...}` outside the bridge; otherwise allowed (with the
/// charge to finish, if any) or refused with a reason, and always whether the
/// price is acknowledged. 503 when MacroDB or the platform cannot answer: the
/// harness refuses the call.
#[tracing::instrument(skip_all, fields(tool = %request.tool, self_only = request.self_only))]
pub async fn admit(
    State(ctx): State<ApiContext>,
    _internal: MacroAuthorizationExtractor<AuthorizationService, InternalOnly>,
    Json(request): Json<AdmitRequest>,
) -> Response {
    let Some(bridge) = ctx.amalgament_bridge.as_ref() else {
        return Json(OutsideActionAdmission {
            linked: false,
            allowed: true,
            action_id: None,
            acknowledged: false,
            reason: None,
        })
        .into_response();
    };
    let Ok(user) = MacroUserIdStr::parse_from_str(&request.user_id).map(CowLike::into_owned) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if request.tool.len() > 128 {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let ledger = PgAgentActionLedger::new(ctx.db.clone());
    match bridge
        .admit_outside_action_reaching(
            &ledger,
            &user,
            &request.tool,
            OutsideCall {
                run: request.run_id,
                require_acknowledgement: request.require_acknowledgement,
                premium: request.premium,
                self_only: request.self_only,
            },
            ctx.amalgament_outside_limits,
        )
        .await
    {
        Ok(OutsideAdmission::NotLinked) => Json(OutsideActionAdmission {
            linked: false,
            allowed: true,
            action_id: None,
            acknowledged: false,
            reason: None,
        })
        .into_response(),
        Ok(OutsideAdmission::Allowed {
            action,
            acknowledged,
        }) => Json(OutsideActionAdmission {
            linked: true,
            allowed: true,
            action_id: action,
            acknowledged,
            reason: None,
        })
        .into_response(),
        Ok(OutsideAdmission::Denied {
            reason,
            acknowledged,
        }) => Json(OutsideActionAdmission {
            linked: true,
            allowed: false,
            action_id: None,
            acknowledged,
            reason: Some(denial(reason)),
        })
        .into_response(),
        Err(error) => {
            tracing::warn!(error = ?error, "outside action admission unavailable");
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
    }
}

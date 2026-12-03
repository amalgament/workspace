//! Admission of an agent's write over MCP, asked by the harness before the
//! tool runs, and finish when it ends.

use authentication_service_client::amalgament_agent_actions::{
    AgentActionAdmission, AgentActionUnits,
};
use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use macro_authorization::{InternalOnly, MacroAuthorizationExtractor};
use macro_user_id::{cowlike::CowLike, user_id::MacroUserIdStr};
use uuid::Uuid;

use crate::{
    api::context::{ApiContext, AuthorizationService},
    domain::amalgament::agent_actions::{ActionRequest, MAX_UNITS_PER_ACTION},
    outbound::amalgament::PgAgentActionLedger,
};

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdmitRequest {
    user_id: String,
    tool: String,
    #[serde(flatten)]
    units: AgentActionUnits,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FinishRequest {
    user_id: String,
    action_id: Uuid,
    succeeded: bool,
}

/// Units outside 0..=MAX_UNITS_PER_ACTION, or a tool name too long to store.
fn malformed(tool: &str, units: &AgentActionUnits) -> bool {
    tool.len() > 128
        || [units.writes, units.bulk_units, units.import_units]
            .iter()
            .any(|n| !(0..=MAX_UNITS_PER_ACTION).contains(n))
}

/// `{"linked": false}` outside the bridge; otherwise allowed (with the
/// action to finish when the tool ends) or refused with a reason. 503 when MacroDB
/// or the platform cannot answer: the harness refuses the write.
#[tracing::instrument(skip_all, fields(tool = %request.tool))]
pub async fn admit(
    State(ctx): State<ApiContext>,
    _internal: MacroAuthorizationExtractor<AuthorizationService, InternalOnly>,
    Json(request): Json<AdmitRequest>,
) -> Response {
    let Some(bridge) = ctx.amalgament_bridge.as_ref() else {
        return Json(AgentActionAdmission::NotLinked).into_response();
    };
    let Ok(user) = MacroUserIdStr::parse_from_str(&request.user_id).map(CowLike::into_owned) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let units = request.units;
    if malformed(&request.tool, &units) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let ledger = PgAgentActionLedger::new(ctx.db.clone());
    let action = ActionRequest {
        writes: units.writes,
        bulk_units: units.bulk_units,
        import_units: units.import_units,
    };
    match bridge
        .admit_agent_action(
            &ledger,
            &user,
            &request.tool,
            action,
            ctx.amalgament_agent_free_writes_per_day,
        )
        .await
    {
        Ok(admission) => Json(AgentActionAdmission::from(admission)).into_response(),
        Err(error) => {
            tracing::warn!(error = ?error, "agent action admission unavailable");
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
    }
}

/// Settle (succeeded) or delete (failed) an admitted action. Only the user
/// who started it, and only before a batch takes it: 404 otherwise.
#[tracing::instrument(skip_all, fields(action_id = %request.action_id, succeeded = request.succeeded))]
pub async fn finish(
    State(ctx): State<ApiContext>,
    _internal: MacroAuthorizationExtractor<AuthorizationService, InternalOnly>,
    Json(request): Json<FinishRequest>,
) -> Response {
    let Some(bridge) = ctx.amalgament_bridge.as_ref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(user) = MacroUserIdStr::parse_from_str(&request.user_id).map(CowLike::into_owned) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let ledger = PgAgentActionLedger::new(ctx.db.clone());
    match bridge
        .finish_agent_action(&ledger, &user, request.action_id, request.succeeded)
        .await
    {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

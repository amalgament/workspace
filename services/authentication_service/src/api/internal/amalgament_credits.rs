//! Whether a linked workspace user's platform organization may spend credits
//! on AI. Asked by AI admission in every host before new billable work.

use authentication_service_client::amalgament_credits::{PlatformCreditCheck, PlatformImportCheck};
use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use macro_auth::amalgament::PlatformOrgId;
use macro_authorization::{InternalOnly, MacroAuthorizationExtractor};
use macro_user_id::{cowlike::CowLike, user_id::MacroUserIdStr};
use uuid::Uuid;

use crate::api::context::{ApiContext, AuthorizationService};
use crate::domain::amalgament::credits::{
    AttemptHold, ChargeLine, ChargeTier, HoldPricing, IMPORT_LIMITS, ImportLimitAlert,
    ORGLESS_IMPORT_LIMITS, PrepaidMessage, ReleaseAttemptError, ReserveAttemptError,
    SettleMessageError, TrimAttemptError,
};

/// The code of a hold refused for the payer's monthly spending limit.
pub const LIMIT_REACHED_CODE: &str = "ai_limit_reached";

/// The code of a hold refused while an organization that never bought
/// credit has its most AI calls in flight: retry shortly.
pub const BUSY_CODE: &str = "ai_busy";

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreditCheckRequest {
    /// The Macro user about to start AI work.
    user_id: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReserveAttemptRequest {
    user_id: String,
    message_id: Uuid,
    attempt_id: Uuid,
    max_provider_cost_micros: String,
    max_tokens: String,
    /// The attempt's model, when it decides the hold's pricing: research
    /// is held at cost. Absent for AI, which is held as before.
    #[serde(default)]
    model: Option<String>,
    /// The platform may hold the quote into the organization's negative
    /// cap rather than refuse at its available credit. Absent: as before.
    #[serde(default)]
    allow_shortfall: bool,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArmAttemptRequest {
    user_id: String,
    organization_id: Uuid,
    message_id: Uuid,
    attempt_id: Uuid,
    reservation_id: Uuid,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseAttemptRequest {
    organization_id: Uuid,
    message_id: Uuid,
    attempt_id: Uuid,
    reservation_id: Uuid,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettleMessageRequest {
    organization_id: Uuid,
    message_id: Uuid,
    reservation_ids: Vec<Uuid>,
    message: SettleLineRequest,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettleAttemptRequest {
    model: String,
    chat: bool,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettleLineRequest {
    tier: String,
    input_tokens: String,
    cached_input_tokens: String,
    output_tokens: String,
    provider_cost_micros: String,
    /// Each attempt's recorded model; when present, the tier is decided
    /// here from these rather than taken from `tier`.
    #[serde(default)]
    attempts: Option<Vec<SettleAttemptRequest>>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrimAttemptRequest {
    organization_id: Uuid,
    message_id: Uuid,
    attempt_id: Uuid,
    reservation_id: Uuid,
    attempt: TrimLineRequest,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct TrimLineRequest {
    input_tokens: String,
    cached_input_tokens: String,
    output_tokens: String,
    provider_cost_micros: String,
    /// The attempt's recorded model, from which its tier is decided here,
    /// by the same rule as its message's at settlement.
    model: SettleAttemptRequest,
}

/// `{"linked": false}` for a user outside the bridge (or when the bridge is
/// not configured); otherwise the platform's answer. 503 when the platform
/// or MacroDB cannot answer, which admission treats as a refusal.
#[tracing::instrument(skip_all)]
pub async fn handler(
    State(ctx): State<ApiContext>,
    _internal: MacroAuthorizationExtractor<AuthorizationService, InternalOnly>,
    Json(request): Json<CreditCheckRequest>,
) -> Response {
    let Some(bridge) = ctx.amalgament_bridge.as_ref() else {
        return Json(PlatformCreditCheck::NotLinked).into_response();
    };
    let Ok(user) = MacroUserIdStr::parse_from_str(&request.user_id).map(CowLike::into_owned) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match bridge
        .credit_check(&user, ctx.amalgament_staff_cap_micros)
        .await
    {
        Ok(check) => Json(check).into_response(),
        Err(error) => {
            tracing::warn!(error = ?error, "platform credit check unavailable");
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
    }
}

/// Whether a linked person's organization has bought credits, which lifts
/// its free import allowance. `{"linked": false}` outside the bridge; 503 when
/// the platform or MacroDB cannot answer, which keeps the allowance.
#[tracing::instrument(skip_all)]
pub async fn import_check(
    State(ctx): State<ApiContext>,
    _internal: MacroAuthorizationExtractor<AuthorizationService, InternalOnly>,
    Json(request): Json<CreditCheckRequest>,
) -> Response {
    let Some(bridge) = ctx.amalgament_bridge.as_ref() else {
        return Json(PlatformImportCheck::NotLinked).into_response();
    };
    let Ok(user) = MacroUserIdStr::parse_from_str(&request.user_id).map(CowLike::into_owned) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match bridge.import_check(&user).await {
        Ok(check) => Json(check).into_response(),
        Err(error) => {
            tracing::warn!(error = ?error, "platform import check unavailable");
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
    }
}

/// Whether a person is listed unlimited staff, who run as themselves in any
/// workspace and never use its credits or purchase standing.
/// `{"staff": true, "platformUserId", "dailyCapMicros"}` for listed staff,
/// `{"staff": false}` otherwise and outside the bridge; 503 when it cannot
/// answer.
#[tracing::instrument(skip_all)]
pub async fn staff_check(
    State(ctx): State<ApiContext>,
    _internal: MacroAuthorizationExtractor<AuthorizationService, InternalOnly>,
    Json(request): Json<CreditCheckRequest>,
) -> Response {
    let Some(bridge) = ctx.amalgament_bridge.as_ref() else {
        return Json(serde_json::json!({ "staff": false })).into_response();
    };
    let Ok(user) = MacroUserIdStr::parse_from_str(&request.user_id).map(CowLike::into_owned) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    // Listed staff also learn their platform user and their own daily cap,
    // which a prepaid workspace holds their unbilled AI against.
    match bridge.staff_identity(&user).await {
        Ok(Some(platform_user)) => Json(serde_json::json!({
            "staff": true,
            "platformUserId": platform_user.as_uuid(),
            "dailyCapMicros": ctx.amalgament_staff_cap_micros.max(0).to_string(),
        }))
        .into_response(),
        Ok(None) => Json(serde_json::json!({ "staff": false })).into_response(),
        Err(error) => {
            tracing::warn!(error = ?error, "platform staff check unavailable");
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
    }
}

/// Whether a person's platform membership is a support role, so routines
/// never run as it (review, 2026-11-13). `{"support": false}` outside the
/// bridge; 503 when the platform or MacroDB cannot answer.
#[tracing::instrument(skip_all)]
pub async fn support_check(
    State(ctx): State<ApiContext>,
    _internal: MacroAuthorizationExtractor<AuthorizationService, InternalOnly>,
    Json(request): Json<CreditCheckRequest>,
) -> Response {
    let Some(bridge) = ctx.amalgament_bridge.as_ref() else {
        return Json(serde_json::json!({ "support": false })).into_response();
    };
    let Ok(user) = MacroUserIdStr::parse_from_str(&request.user_id).map(CowLike::into_owned) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match bridge.support_role_check(&user).await {
        Ok(support) => Json(serde_json::json!({ "support": support })).into_response(),
        Err(error) => {
            tracing::warn!(error = ?error, "platform support role check unavailable");
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportLimitRequest {
    /// The person whose import tripped the limit; absent for the
    /// all-organizations tripwire.
    user_id: Option<String>,
    limit: String,
    app: Option<String>,
    calls: Option<u64>,
}

/// Tell the operator that an internal import limit tripped. Every field is
/// checked against a fixed set before it reaches the platform, which renders
/// fixed text. `{"alerted": bool}`; 503 when the platform cannot answer, so
/// the workspace sends it again.
#[tracing::instrument(skip_all)]
pub async fn import_limit_tripped(
    State(ctx): State<ApiContext>,
    _internal: MacroAuthorizationExtractor<AuthorizationService, InternalOnly>,
    Json(request): Json<ImportLimitRequest>,
) -> Response {
    let Some(bridge) = ctx.amalgament_bridge.as_ref() else {
        return Json(serde_json::json!({ "alerted": false })).into_response();
    };
    let Some(limit) = IMPORT_LIMITS
        .iter()
        .copied()
        .find(|limit| *limit == request.limit)
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let app_ok = |app: &str| {
        (2..=32).contains(&app.len()) && app.bytes().all(|byte| byte.is_ascii_lowercase())
    };
    // The totals across every organization name no person and no app; every
    // other limit names both.
    let user = match (
        ORGLESS_IMPORT_LIMITS.contains(&limit),
        &request.user_id,
        &request.app,
    ) {
        (true, None, None) => None,
        (false, Some(user), Some(app)) if app_ok(app) => {
            match MacroUserIdStr::parse_from_str(user).map(CowLike::into_owned) {
                Ok(user) => Some(user),
                Err(_) => return StatusCode::BAD_REQUEST.into_response(),
            }
        }
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    let alert = ImportLimitAlert {
        limit,
        app: request.app,
        calls: request.calls,
    };
    match bridge.alert_import_limit(user.as_ref(), &alert).await {
        Ok(alerted) => Json(serde_json::json!({ "alerted": alerted })).into_response(),
        Err(error) => {
            tracing::warn!(error = ?error, "import limit alert unavailable");
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
    }
}

/// Reserve one bounded provider attempt for a current linked person.
#[tracing::instrument(skip_all)]
pub async fn reserve(
    State(ctx): State<ApiContext>,
    _internal: MacroAuthorizationExtractor<AuthorizationService, InternalOnly>,
    Json(request): Json<ReserveAttemptRequest>,
) -> Response {
    let Some(bridge) = ctx.amalgament_bridge.as_ref() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(user) = MacroUserIdStr::parse_from_str(&request.user_id).map(CowLike::into_owned) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let (Ok(max_provider_cost_micros), Ok(max_tokens)) = (
        request.max_provider_cost_micros.parse::<u64>(),
        request.max_tokens.parse::<u64>(),
    ) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match bridge
        .reserve_ai_attempt(
            &user,
            request.message_id,
            request.attempt_id,
            max_provider_cost_micros,
            max_tokens,
            HoldPricing::of_model(request.model.as_deref()),
            request.allow_shortfall,
        )
        .await
    {
        Ok(AttemptHold::Held(hold)) => Json(hold).into_response(),
        Ok(AttemptHold::Unbilled { organization_id }) => Json(serde_json::json!({
            "unbilled": true,
            "organizationId": organization_id,
        }))
        .into_response(),
        Err(ReserveAttemptError::NotMember) => StatusCode::NOT_FOUND.into_response(),
        Err(ReserveAttemptError::Denied) => StatusCode::PAYMENT_REQUIRED.into_response(),
        // A refusal the person sees, told apart from no credit by its code.
        Err(ReserveAttemptError::LimitReached) => (
            StatusCode::PAYMENT_REQUIRED,
            Json(serde_json::json!({ "code": LIMIT_REACHED_CODE })),
        )
            .into_response(),
        // Busy: the person is told to try again shortly.
        Err(ReserveAttemptError::Busy) => (
            StatusCode::PAYMENT_REQUIRED,
            Json(serde_json::json!({ "code": BUSY_CODE })),
        )
            .into_response(),
        Err(ReserveAttemptError::PrepaidOff) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        Err(ReserveAttemptError::Conflict) => StatusCode::CONFLICT.into_response(),
        Err(ReserveAttemptError::Unavailable) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

/// Promote a persisted provisional hold without rechecking current membership.
#[tracing::instrument(skip_all)]
pub async fn arm(
    State(ctx): State<ApiContext>,
    _internal: MacroAuthorizationExtractor<AuthorizationService, InternalOnly>,
    Json(request): Json<ArmAttemptRequest>,
) -> Response {
    let Some(bridge) = ctx.amalgament_bridge.as_ref() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(user) = MacroUserIdStr::parse_from_str(&request.user_id).map(CowLike::into_owned) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match bridge
        .arm_ai_attempt(
            &user,
            request.organization_id,
            request.message_id,
            request.attempt_id,
            request.reservation_id,
        )
        .await
    {
        Ok(armed) => Json(serde_json::json!({ "armed": armed })).into_response(),
        Err(ReserveAttemptError::NotMember) => StatusCode::NOT_FOUND.into_response(),
        Err(ReserveAttemptError::Denied) => StatusCode::PAYMENT_REQUIRED.into_response(),
        Err(ReserveAttemptError::LimitReached) => StatusCode::FORBIDDEN.into_response(),
        Err(ReserveAttemptError::Busy) => StatusCode::PAYMENT_REQUIRED.into_response(),
        Err(ReserveAttemptError::PrepaidOff) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        Err(ReserveAttemptError::Conflict) => StatusCode::CONFLICT.into_response(),
        Err(ReserveAttemptError::Unavailable) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

/// Release a closed run's unadmitted hold against its original organization.
#[tracing::instrument(skip_all)]
pub async fn release(
    State(ctx): State<ApiContext>,
    _internal: MacroAuthorizationExtractor<AuthorizationService, InternalOnly>,
    Json(request): Json<ReleaseAttemptRequest>,
) -> Response {
    let Some(bridge) = ctx.amalgament_bridge.as_ref() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Some(organization_id) = PlatformOrgId::new(request.organization_id) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match bridge
        .release_ai_attempt(
            organization_id,
            request.message_id,
            request.attempt_id,
            request.reservation_id,
        )
        .await
    {
        Ok(released) => Json(serde_json::json!({ "released": released })).into_response(),
        Err(ReleaseAttemptError::Conflict) => StatusCode::CONFLICT.into_response(),
        Err(ReleaseAttemptError::Unavailable) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

/// Charge one completed message against its original holds, regardless of current membership.
#[tracing::instrument(skip_all)]
pub async fn settle(
    State(ctx): State<ApiContext>,
    _internal: MacroAuthorizationExtractor<AuthorizationService, InternalOnly>,
    Json(request): Json<SettleMessageRequest>,
) -> Response {
    let Some(bridge) = ctx.amalgament_bridge.as_ref() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Some(organization_id) = PlatformOrgId::new(request.organization_id) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let tier = match (request.message.tier.as_str(), &request.message.attempts) {
        (_, Some(attempts)) => ChargeTier::of_message(
            attempts
                .iter()
                .map(|attempt| (attempt.model.as_str(), attempt.chat)),
            &ctx.amalgament_standard_models,
        ),
        // Without attempts nothing proves the model, so never standard.
        ("standard" | "premium", None) => ChargeTier::Premium,
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    let parse = |value: &str| value.parse::<i64>();
    let (Ok(input_tokens), Ok(cached_input_tokens), Ok(output_tokens), Ok(cost_micros)) = (
        parse(&request.message.input_tokens),
        parse(&request.message.cached_input_tokens),
        parse(&request.message.output_tokens),
        parse(&request.message.provider_cost_micros),
    ) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let message = PrepaidMessage {
        organization_id,
        message_id: request.message_id,
        reservation_ids: request.reservation_ids,
        line: ChargeLine {
            tier,
            input_tokens,
            cached_input_tokens,
            output_tokens,
            cost_micros,
        },
    };
    match bridge.settle_ai_message(&message).await {
        Ok(result) => Json(serde_json::json!({
            "chargedMinor": result.charged_minor.to_string(),
            "replayed": result.replayed,
        }))
        .into_response(),
        Err(SettleMessageError::Conflict) => StatusCode::CONFLICT.into_response(),
        Err(SettleMessageError::Held) => StatusCode::LOCKED.into_response(),
        Err(SettleMessageError::Unavailable) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

/// Lower one armed hold to what its finished attempt can add to its
/// message's price. The platform checks the exact hold and only lowers it.
#[tracing::instrument(skip_all)]
pub async fn trim(
    State(ctx): State<ApiContext>,
    _internal: MacroAuthorizationExtractor<AuthorizationService, InternalOnly>,
    Json(request): Json<TrimAttemptRequest>,
) -> Response {
    let Some(bridge) = ctx.amalgament_bridge.as_ref() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Some(organization_id) = PlatformOrgId::new(request.organization_id) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let attempt = request.attempt;
    let parse = |value: &str| value.parse::<i64>();
    let (Ok(input_tokens), Ok(cached_input_tokens), Ok(output_tokens), Ok(cost_micros)) = (
        parse(&attempt.input_tokens),
        parse(&attempt.cached_input_tokens),
        parse(&attempt.output_tokens),
        parse(&attempt.provider_cost_micros),
    ) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let line = ChargeLine {
        tier: ChargeTier::of_message(
            std::iter::once((attempt.model.model.as_str(), attempt.model.chat)),
            &ctx.amalgament_standard_models,
        ),
        input_tokens,
        cached_input_tokens,
        output_tokens,
        cost_micros,
    };
    match bridge
        .trim_ai_attempt(
            organization_id,
            request.message_id,
            request.attempt_id,
            request.reservation_id,
            &line,
        )
        .await
    {
        Ok(hold) => Json(serde_json::json!({
            "amountMinor": hold.amount_minor.to_string(),
            "trimmed": hold.trimmed,
            "raised": hold.raised,
        }))
        .into_response(),
        Err(TrimAttemptError::Conflict) => StatusCode::CONFLICT.into_response(),
        Err(TrimAttemptError::Unavailable) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

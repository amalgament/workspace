//! The platform's credit routes and MacroDB charge batches.

#[cfg(test)]
mod test;

use macro_auth::amalgament::{PlatformOrgId, PlatformUserId};
use macro_user_id::user_id::MacroUserIdStr;
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use super::{BRIDGE_KEY_HEADER, HttpPlatformMemberVerifier};
use crate::domain::amalgament::{
    BridgeError,
    credits::{
        ActionUnits, AttemptHold, AttemptReservation, ChargeBatch, ChargeBatches, ChargeFailure,
        ChargeLine, ChargeTier, CheckPurpose, CreditDecision, HoldPricing, MessageSettlement,
        OutsideDecision, OutsideDenial, PendingUsage, PlatformCreditDenial, PlatformCredits,
        PrepaidMessage, PrepaidPlatformCredits, ReleaseAttemptError, ReserveAttemptError,
        SettleMessageError, TrimAttemptError, TrimmedHold,
    },
};

/// Usage this recent is left for the next pass, so a completion still
/// writing its rows is not split across batches by a slow commit.
const BATCH_MIN_AGE_SECONDS: f64 = 5.0;

/// A chat message's calls are batched only once the message has written
/// nothing for this long, so one message is never split across batches and
/// priced twice. Longer than the chat stream's 3-minute idle timeout.
const REQUEST_QUIET_SECONDS: f64 = 240.0;

/// Refused posts before a batch is logged as stuck: about an hour while the
/// batch is posted every pass (once a minute), longer when more than
/// UNCHARGED_PER_PASS batches wait. Outages do not count.
const STUCK_AFTER_ATTEMPTS: i32 = 60;

/// Whether a refused post leaves the batch stuck, for an operator.
fn is_stuck(refused: bool, failed_attempts: i32) -> bool {
    refused && failed_attempts >= STUCK_AFTER_ATTEMPTS
}

/// The most chat messages one batch takes, below [`MAX_LINES`] with room for
/// the shared line of calls outside a message.
const MESSAGES_PER_BATCH: i64 = 250;

/// The most lines one batch carries (the platform's own limit, set to fit
/// its 64 KB request body). A batch with
/// more is posted without lines and charged at cost plus the fee, so it can
/// never be refused and left unbilled.
const MAX_LINES: usize = 300;

/// Batches posted per pass; the rest wait for the next one.
const UNCHARGED_PER_PASS: i64 = 500;

/// The product the platform charges these batches to.
const PRODUCT: &str = "macro";

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum PlatformDenial {
    NoCredit,
    LimitReached,
    PrepaidRequired,
    NotChargedYet,
    SupportNoBudget,
}

/// The platform's error envelope: `{"error": {"code": "..."}}`.
#[derive(Deserialize)]
struct ErrorBody {
    error: ErrorCode,
}

#[derive(Deserialize)]
struct ErrorCode {
    code: String,
    #[serde(default)]
    message: String,
}

/// The platform's error code, if its body has one.
async fn error_code(response: reqwest::Response) -> Option<String> {
    error_body(response).await.map(|error| error.code)
}

/// The platform's error code and message, if its body has them.
async fn error_body(response: reqwest::Response) -> Option<ErrorCode> {
    response
        .json::<ErrorBody>()
        .await
        .ok()
        .map(|body| body.error)
}

/// The platform's words for refusing a hold while an organization that
/// never bought credit has its most AI calls in flight
/// (`CALLS_IN_FLIGHT_REFUSAL`, code `insufficient_credits`).
const CALLS_IN_FLIGHT_MARK: &str = "ai is busy with other requests";

#[derive(Deserialize)]
struct CheckResponse {
    allowed: bool,
    #[serde(default)]
    reason: Option<PlatformDenial>,
    /// Support or listed staff: allowed and never billed to the organization.
    #[serde(default)]
    unbilled: bool,
}

/// The answer to the "staff" purpose.
#[derive(Deserialize)]
struct StaffResponse {
    staff: bool,
}

/// How long a "not staff" answer is reused, per person and organization.
/// A "staff" answer is never reused, so removal from the platform's list
/// takes effect on the next call; a stale "not staff" only bills normally.
const NOT_STAFF_FOR: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Deserialize)]
struct AlertResponse {
    alerted: bool,
}

#[derive(Deserialize)]
struct ImportCheckResponse {
    allowed: bool,
    #[serde(default)]
    reason: Option<ImportReason>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ImportReason {
    PurchaseRequired,
}

#[derive(Deserialize)]
struct OutsideCheckResponse {
    allowed: bool,
    acknowledged: bool,
    #[serde(default)]
    reason: Option<OutsideReason>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum OutsideReason {
    PurchaseRequired,
    AcknowledgementRequired,
    NoCredit,
    LimitReached,
    PrepaidRequired,
    NotChargedYet,
    SupportNoBudget,
}

#[derive(Deserialize)]
struct ArmResponse {
    armed: bool,
    #[serde(default)]
    replayed: bool,
}

#[derive(Deserialize)]
struct ReleaseResponse {
    released: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TrimResponse {
    amount_minor: String,
    trimmed: bool,
    /// Sent by a platform that raises a hold to an attempt that cost more.
    #[serde(default)]
    raised: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ChargeRequest {
    org_id: Uuid,
    product: &'static str,
    batch_id: String,
    provider_cost_micros: String,
    calls: String,
    /// Omitted when empty: the platform then charges the batch at cost plus
    /// the fee, as it did before lines existed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    messages: Vec<ChargeMessage>,
    /// Omitted when the batch charges no agent actions.
    #[serde(skip_serializing_if = "Option::is_none")]
    actions: Option<ActionsBody>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ActionsBody {
    writes: String,
    bulk_units: String,
    import_units: String,
    /// Omitted when zero, so a batch without outside actions posts the
    /// body it posted before they existed.
    #[serde(skip_serializing_if = "Option::is_none")]
    outside_calls: Option<String>,
    /// Premium outside calls (the most expensive app tier), omitted when
    /// zero for the same reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    outside_premium_calls: Option<String>,
}

impl ActionsBody {
    fn of(units: &ActionUnits) -> Option<Self> {
        (!units.is_empty()).then(|| Self {
            writes: units.writes.to_string(),
            bulk_units: units.bulk_units.to_string(),
            import_units: units.import_units.to_string(),
            outside_calls: (units.outside_calls != 0).then(|| units.outside_calls.to_string()),
            outside_premium_calls: (units.outside_premium_calls != 0)
                .then(|| units.outside_premium_calls.to_string()),
        })
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ChargeMessage {
    tier: &'static str,
    input_tokens: String,
    cached_input_tokens: String,
    output_tokens: String,
    provider_cost_micros: String,
}

impl From<&ChargeLine> for ChargeMessage {
    fn from(line: &ChargeLine) -> Self {
        Self {
            tier: match line.tier {
                ChargeTier::Standard => "standard",
                ChargeTier::Premium => "premium",
                ChargeTier::AtCost => "at_cost",
            },
            input_tokens: line.input_tokens.to_string(),
            cached_input_tokens: line.cached_input_tokens.to_string(),
            output_tokens: line.output_tokens.to_string(),
            provider_cost_micros: line.cost_micros.to_string(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChargeResponse {
    charged_minor: String,
}

/// A hold, or `{"unbilled": true}` for listed staff, who hold nothing.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReserveResponse {
    #[serde(default)]
    unbilled: bool,
    reservation_id: Option<Uuid>,
    amount_minor: Option<String>,
    /// The quote, from a platform that can hold into its negative cap:
    /// always the amount held.
    #[serde(default)]
    quoted_amount_minor: Option<String>,
    replayed: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettleResponse {
    charged_minor: String,
    replayed: bool,
    #[serde(default)]
    exceeded_minor: Option<String>,
    #[serde(default)]
    uncharged_minor: Option<String>,
}

impl HttpPlatformMemberVerifier {
    fn bridge_post(&self, route: &str) -> Result<reqwest::RequestBuilder, BridgeError> {
        let url = self
            .origin
            .join(route)
            .map_err(|_| BridgeError::Unavailable)?;
        let mut headers = reqwest::header::HeaderMap::new();
        macro_tower_layers::inject_trace_headers(&mut headers);
        Ok(self
            .client
            .post(url)
            .headers(headers)
            .header(BRIDGE_KEY_HEADER, &self.bridge_key))
    }
}

impl PlatformCredits for HttpPlatformMemberVerifier {
    async fn check_credit(
        &self,
        platform_user: PlatformUserId,
        platform_org: PlatformOrgId,
        pending: PendingUsage,
        purpose: CheckPurpose,
    ) -> Result<CreditDecision, BridgeError> {
        let mut body = serde_json::json!({
            "orgId": platform_org.as_uuid(),
            "userId": platform_user.as_uuid(),
            "pendingCostMicros": pending.cost_micros.to_string(),
            "pendingMessages": pending.messages.to_string(),
            "pendingTokens": pending.tokens.to_string(),
            "pendingActions": {
                "writes": pending.actions.writes.to_string(),
                "bulkUnits": pending.actions.bulk_units.to_string(),
                "importUnits": pending.actions.import_units.to_string(),
            },
        });
        if pending.actions.outside_premium_calls != 0 {
            body["pendingActions"]["outsidePremiumCalls"] =
                serde_json::Value::from(pending.actions.outside_premium_calls.to_string());
        }
        // Outside calls are sent only when some are pending, so a check
        // without them posts the body it posted before they existed.
        if pending.actions.outside_calls != 0 {
            body["pendingActions"]["outsideCalls"] =
                serde_json::Value::from(pending.actions.outside_calls.to_string());
        }
        if pending.actions.outside_premium_calls != 0 {
            body["pendingActions"]["outsidePremiumCalls"] =
                serde_json::Value::from(pending.actions.outside_premium_calls.to_string());
        }
        // An AI check names no purpose (a prepaid platform answers it with
        // `prepaid_required`); only agent actions name theirs.
        if purpose == CheckPurpose::AgentAction {
            body["purpose"] = serde_json::Value::from(purpose.as_str());
        }
        let response = self
            .bridge_post("/api/v1/bridge/credits/check")?
            .json(&body)
            .send()
            .await
            .map_err(|_| BridgeError::Unavailable)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(CreditDecision::Denied(PlatformCreditDenial::NotMember));
        }
        if response.status() == StatusCode::UNPROCESSABLE_ENTITY {
            // A request the platform does not accept is a bug on this side.
            tracing::error!(
                purpose = purpose.as_str(),
                "the platform rejected a credit check as malformed"
            );
            return Err(BridgeError::Unavailable);
        }
        // Any other refusal, including a wrong key, is an outage: AI work is
        // refused until the platform answers.
        if response.status() != StatusCode::OK {
            return Err(BridgeError::Unavailable);
        }
        let answer: CheckResponse = response
            .json()
            .await
            .map_err(|_| BridgeError::Unavailable)?;
        match (answer.allowed, answer.reason) {
            (true, None) if answer.unbilled => Ok(CreditDecision::Unbilled),
            (true, None) => Ok(CreditDecision::Allowed),
            (false, Some(PlatformDenial::NoCredit)) => {
                Ok(CreditDecision::Denied(PlatformCreditDenial::NoCredit))
            }
            (false, Some(PlatformDenial::LimitReached)) => {
                Ok(CreditDecision::Denied(PlatformCreditDenial::LimitReached))
            }
            (false, Some(PlatformDenial::PrepaidRequired)) => Ok(CreditDecision::Denied(
                PlatformCreditDenial::PrepaidRequired,
            )),
            (false, Some(PlatformDenial::NotChargedYet)) => {
                Ok(CreditDecision::Denied(PlatformCreditDenial::NotChargedYet))
            }
            (false, Some(PlatformDenial::SupportNoBudget)) => Ok(CreditDecision::Denied(
                PlatformCreditDenial::SupportNoBudget,
            )),
            _ => Err(BridgeError::Unavailable),
        }
    }

    async fn check_outside_action(
        &self,
        platform_user: PlatformUserId,
        platform_org: PlatformOrgId,
        pending: PendingUsage,
        charged: bool,
        premium: bool,
    ) -> Result<OutsideDecision, BridgeError> {
        let mut body = serde_json::json!({
            "orgId": platform_org.as_uuid(),
            "userId": platform_user.as_uuid(),
            "purpose": "outside_action",
            "charged": charged,
            "pendingCostMicros": pending.cost_micros.to_string(),
            "pendingMessages": pending.messages.to_string(),
            "pendingTokens": pending.tokens.to_string(),
            "pendingActions": {
                "writes": pending.actions.writes.to_string(),
                "bulkUnits": pending.actions.bulk_units.to_string(),
                "importUnits": pending.actions.import_units.to_string(),
                "outsideCalls": pending.actions.outside_calls.to_string(),
            },
        });
        // Sent only for a premium call, so other checks post the body they
        // posted before premium calls existed.
        if premium {
            body["premium"] = serde_json::Value::Bool(true);
        }
        if pending.actions.outside_premium_calls != 0 {
            body["pendingActions"]["outsidePremiumCalls"] =
                serde_json::Value::from(pending.actions.outside_premium_calls.to_string());
        }
        let response = self
            .bridge_post("/api/v1/bridge/credits/check")?
            .json(&body)
            .send()
            .await
            .map_err(|_| BridgeError::Unavailable)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(OutsideDecision {
                acknowledged: false,
                denial: Some(OutsideDenial::Credit(PlatformCreditDenial::NotMember)),
            });
        }
        if response.status() != StatusCode::OK {
            if response.status() == StatusCode::UNPROCESSABLE_ENTITY {
                tracing::error!("the platform rejected an outside-action check as malformed");
            }
            // Refused until the platform answers.
            return Err(BridgeError::Unavailable);
        }
        let answer: OutsideCheckResponse = response
            .json()
            .await
            .map_err(|_| BridgeError::Unavailable)?;
        let denial = match (answer.allowed, answer.reason) {
            (true, None) => None,
            (false, Some(reason)) => Some(match reason {
                OutsideReason::PurchaseRequired => OutsideDenial::PurchaseRequired,
                OutsideReason::AcknowledgementRequired => OutsideDenial::AcknowledgementRequired,
                OutsideReason::NoCredit => OutsideDenial::Credit(PlatformCreditDenial::NoCredit),
                OutsideReason::LimitReached => {
                    OutsideDenial::Credit(PlatformCreditDenial::LimitReached)
                }
                OutsideReason::PrepaidRequired => {
                    OutsideDenial::Credit(PlatformCreditDenial::PrepaidRequired)
                }
                OutsideReason::NotChargedYet => {
                    OutsideDenial::Credit(PlatformCreditDenial::NotChargedYet)
                }
                OutsideReason::SupportNoBudget => {
                    OutsideDenial::Credit(PlatformCreditDenial::SupportNoBudget)
                }
            }),
            _ => return Err(BridgeError::Unavailable),
        };
        Ok(OutsideDecision {
            acknowledged: answer.acknowledged,
            denial,
        })
    }

    async fn is_staff(
        &self,
        platform_user: PlatformUserId,
        platform_org: PlatformOrgId,
    ) -> Result<bool, BridgeError> {
        let key = (platform_user.as_uuid(), platform_org.as_uuid());
        if let Ok(mut recent) = self.not_staff.lock() {
            match recent.get(&key) {
                Some(at) if at.elapsed() < NOT_STAFF_FOR => return Ok(false),
                Some(_) => {
                    recent.remove(&key);
                }
                None => {}
            }
        }
        let response = self
            .bridge_post("/api/v1/bridge/credits/check")?
            .json(&serde_json::json!({
                "orgId": platform_org.as_uuid().to_string(),
                "userId": platform_user.as_uuid().to_string(),
                "purpose": "staff",
            }))
            .send()
            .await
            .map_err(|_| BridgeError::Unavailable)?;
        // No longer a member: nobody here, so not staff here either.
        let staff = if response.status() == StatusCode::NOT_FOUND {
            false
        } else if response.status() == StatusCode::OK {
            response
                .json::<StaffResponse>()
                .await
                .map_err(|_| BridgeError::Unavailable)?
                .staff
        } else {
            return Err(BridgeError::Unavailable);
        };
        if !staff && let Ok(mut recent) = self.not_staff.lock() {
            recent.insert(key, std::time::Instant::now());
        }
        Ok(staff)
    }

    async fn alert_staff_cost(
        &self,
        platform_user: PlatformUserId,
        cost_micros: i64,
    ) -> Result<bool, BridgeError> {
        let response = self
            .bridge_post("/api/v1/bridge/unlimited/cost-alert")?
            .json(&serde_json::json!({
                "userId": platform_user.as_uuid().to_string(),
                "costMicros": cost_micros.max(0).to_string(),
            }))
            .send()
            .await
            .map_err(|_| BridgeError::Unavailable)?;
        if response.status() != StatusCode::OK {
            return Err(BridgeError::Unavailable);
        }
        #[derive(Deserialize)]
        struct Alerted {
            alerted: bool,
        }
        Ok(response
            .json::<Alerted>()
            .await
            .map_err(|_| BridgeError::Unavailable)?
            .alerted)
    }

    async fn alert_import_limit(
        &self,
        member: Option<(PlatformUserId, PlatformOrgId)>,
        alert: &crate::domain::amalgament::credits::ImportLimitAlert,
    ) -> Result<bool, BridgeError> {
        let mut body = serde_json::json!({ "limit": alert.limit });
        if let Some((user, org)) = member {
            body["orgId"] = serde_json::Value::from(org.as_uuid().to_string());
            body["userId"] = serde_json::Value::from(user.as_uuid().to_string());
        }
        if let Some(app) = &alert.app {
            body["app"] = serde_json::Value::from(app.as_str());
        }
        if let Some(calls) = alert.calls {
            body["calls"] = serde_json::Value::from(calls.to_string());
        }
        let response = self
            .bridge_post("/api/v1/bridge/imports/limit-tripped")?
            .json(&body)
            .send()
            .await
            .map_err(|_| BridgeError::Unavailable)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Err(BridgeError::NotFound);
        }
        if response.status() == StatusCode::UNPROCESSABLE_ENTITY {
            // Refused as it stands: sending it again cannot help, so it is
            // answered as not emailed and the workspace stops sending it.
            tracing::error!(
                limit = alert.limit,
                "the platform rejected an import limit alert as malformed"
            );
            return Ok(false);
        }
        if response.status() != StatusCode::OK {
            return Err(BridgeError::Unavailable);
        }
        let answer: AlertResponse = response
            .json()
            .await
            .map_err(|_| BridgeError::Unavailable)?;
        Ok(answer.alerted)
    }

    async fn has_purchased(
        &self,
        platform_user: PlatformUserId,
        platform_org: PlatformOrgId,
    ) -> Result<bool, BridgeError> {
        let response = self
            .bridge_post("/api/v1/bridge/credits/check")?
            .json(&serde_json::json!({
                "orgId": platform_org.as_uuid(),
                "userId": platform_user.as_uuid(),
                "purpose": "import",
            }))
            .send()
            .await
            .map_err(|_| BridgeError::Unavailable)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Err(BridgeError::NotFound);
        }
        if response.status() != StatusCode::OK {
            if response.status() == StatusCode::UNPROCESSABLE_ENTITY {
                // A platform without the import purpose yet: the free
                // allowance stays until it is deployed.
                tracing::warn!("the platform rejected an import check");
            }
            return Err(BridgeError::Unavailable);
        }
        let answer: ImportCheckResponse = response
            .json()
            .await
            .map_err(|_| BridgeError::Unavailable)?;
        match (answer.allowed, answer.reason) {
            (true, None) => Ok(true),
            (false, Some(ImportReason::PurchaseRequired)) => Ok(false),
            _ => Err(BridgeError::Unavailable),
        }
    }

    async fn charge_batch(&self, batch: &ChargeBatch) -> Result<i64, ChargeFailure> {
        let response = self
            .bridge_post("/api/v1/bridge/credits/charges")
            .map_err(|_| ChargeFailure::Unavailable)?
            .json(&ChargeRequest {
                org_id: batch.org.as_uuid(),
                product: PRODUCT,
                batch_id: batch.id.to_string(),
                provider_cost_micros: batch.cost_micros.to_string(),
                calls: batch.sent_calls().to_string(),
                messages: batch.lines.iter().map(ChargeMessage::from).collect(),
                actions: ActionsBody::of(&batch.actions),
            })
            .send()
            .await
            .map_err(|_| ChargeFailure::Unavailable)?;
        if response.status() == StatusCode::LOCKED {
            // Held (423): past the organization's balance or limit, actions
            // the platform does not charge yet, or a batch too large. It stays
            // uncharged and is posted again, after newer batches, until there
            // is room.
            tracing::warn!(batch_id = %batch.id, org_id = %batch.org.as_uuid(), "the platform is holding an AI charge batch");
            return Err(ChargeFailure::Refused);
        }
        if response.status().is_client_error() {
            // Refused as malformed: a fault on this side. It is retried like
            // any failure, after newer batches, and needs an operator. A
            // prepaid platform refuses any AI in a batch (`prepaid_ai_in_batch`):
            // that usage should never have been counted.
            let status = response.status().as_u16();
            let code = error_code(response).await;
            tracing::error!(batch_id = %batch.id, status, code = code.as_deref().unwrap_or(""), "the platform refused an AI charge batch");
            if code.as_deref() == Some("prepaid_ai_in_batch") {
                return Err(ChargeFailure::PrepaidAi);
            }
            return Err(ChargeFailure::Refused);
        }
        if response.status() != StatusCode::OK {
            return Err(ChargeFailure::Unavailable);
        }
        let charged: ChargeResponse = response
            .json()
            .await
            .map_err(|_| ChargeFailure::Unavailable)?;
        charged
            .charged_minor
            .parse()
            .map_err(|_| ChargeFailure::Unavailable)
    }
}

impl PrepaidPlatformCredits for HttpPlatformMemberVerifier {
    async fn release_attempt(
        &self,
        organization_id: PlatformOrgId,
        message_id: Uuid,
        attempt_id: Uuid,
        reservation_id: Uuid,
    ) -> Result<bool, ReleaseAttemptError> {
        let response = self
            .bridge_post("/api/v1/bridge/credits/release")
            .map_err(|_| ReleaseAttemptError::Unavailable)?
            .json(&serde_json::json!({
                "orgId": organization_id.as_uuid(),
                "product": PRODUCT,
                "messageId": message_id,
                "attemptId": attempt_id,
                "reservationId": reservation_id,
            }))
            .send()
            .await
            .map_err(|_| ReleaseAttemptError::Unavailable)?;
        match response.status() {
            StatusCode::OK => response
                .json::<ReleaseResponse>()
                .await
                .map(|body| body.released)
                .map_err(|_| ReleaseAttemptError::Unavailable),
            StatusCode::NOT_FOUND | StatusCode::CONFLICT | StatusCode::UNPROCESSABLE_ENTITY => {
                Err(ReleaseAttemptError::Conflict)
            }
            _ => Err(ReleaseAttemptError::Unavailable),
        }
    }

    async fn trim_attempt(
        &self,
        organization_id: PlatformOrgId,
        message_id: Uuid,
        attempt_id: Uuid,
        reservation_id: Uuid,
        line: &ChargeLine,
    ) -> Result<TrimmedHold, TrimAttemptError> {
        let tier = match line.tier {
            ChargeTier::Standard => "standard",
            ChargeTier::Premium => "premium",
            ChargeTier::AtCost => "at_cost",
        };
        let response = self
            .bridge_post("/api/v1/bridge/credits/trim")
            .map_err(|_| TrimAttemptError::Unavailable)?
            .json(&serde_json::json!({
                "orgId": organization_id.as_uuid(),
                "product": PRODUCT,
                "messageId": message_id,
                "attemptId": attempt_id,
                "reservationId": reservation_id,
                "attempt": {
                    "tier": tier,
                    "inputTokens": line.input_tokens.to_string(),
                    "cachedInputTokens": line.cached_input_tokens.to_string(),
                    "outputTokens": line.output_tokens.to_string(),
                    "providerCostMicros": line.cost_micros.to_string(),
                },
            }))
            .send()
            .await
            .map_err(|_| TrimAttemptError::Unavailable)?;
        match response.status() {
            StatusCode::OK => {
                let body = response
                    .json::<TrimResponse>()
                    .await
                    .map_err(|_| TrimAttemptError::Unavailable)?;
                Ok(TrimmedHold {
                    amount_minor: body
                        .amount_minor
                        .parse()
                        .map_err(|_| TrimAttemptError::Unavailable)?,
                    trimmed: body.trimmed,
                    raised: body.raised,
                })
            }
            StatusCode::NOT_FOUND | StatusCode::CONFLICT | StatusCode::UNPROCESSABLE_ENTITY => {
                Err(TrimAttemptError::Conflict)
            }
            _ => Err(TrimAttemptError::Unavailable),
        }
    }

    async fn settle_message(
        &self,
        message: &PrepaidMessage,
    ) -> Result<MessageSettlement, SettleMessageError> {
        let tier = match message.line.tier {
            ChargeTier::Standard => "standard",
            ChargeTier::Premium => "premium",
            ChargeTier::AtCost => "at_cost",
        };
        let response = self
            .bridge_post("/api/v1/bridge/credits/settle")
            .map_err(|_| SettleMessageError::Unavailable)?
            .json(&serde_json::json!({
                "orgId": message.organization_id.as_uuid(),
                "product": PRODUCT,
                "messageId": message.message_id,
                "reservationIds": message.reservation_ids,
                "message": {
                    "tier": tier,
                    "inputTokens": message.line.input_tokens.to_string(),
                    "cachedInputTokens": message.line.cached_input_tokens.to_string(),
                    "outputTokens": message.line.output_tokens.to_string(),
                    "providerCostMicros": message.line.cost_micros.to_string(),
                },
            }))
            .send()
            .await
            .map_err(|_| SettleMessageError::Unavailable)?;
        match response.status() {
            StatusCode::OK => {
                let body: SettleResponse = response
                    .json()
                    .await
                    .map_err(|_| SettleMessageError::Unavailable)?;
                let minor = |value: Option<String>| match value {
                    None => Ok(0),
                    Some(value) => value.parse().map_err(|_| SettleMessageError::Unavailable),
                };
                let settlement = MessageSettlement {
                    charged_minor: body
                        .charged_minor
                        .parse()
                        .map_err(|_| SettleMessageError::Unavailable)?,
                    replayed: body.replayed,
                    exceeded_minor: minor(body.exceeded_minor)?,
                    uncharged_minor: minor(body.uncharged_minor)?,
                };
                // A replay carries the stored remainder, already reported by
                // the first settlement; report it once.
                if settlement.uncharged_minor > 0 && !settlement.replayed {
                    // Settled all the same: posting it again cannot charge more.
                    tracing::warn!(
                        run_id = %message.message_id,
                        org_id = %message.organization_id.as_uuid(),
                        uncharged_minor = settlement.uncharged_minor,
                        exceeded_minor = settlement.exceeded_minor,
                        "a prepaid AI message cost more than the platform could charge"
                    );
                }
                Ok(settlement)
            }
            StatusCode::NOT_FOUND | StatusCode::CONFLICT | StatusCode::UNPROCESSABLE_ENTITY => {
                Err(SettleMessageError::Conflict)
            }
            StatusCode::LOCKED => Err(SettleMessageError::Held),
            _ => Err(SettleMessageError::Unavailable),
        }
    }

    async fn arm_attempt(
        &self,
        platform_user: PlatformUserId,
        platform_org: PlatformOrgId,
        message_id: Uuid,
        attempt_id: Uuid,
        reservation_id: Uuid,
    ) -> Result<bool, ReserveAttemptError> {
        let response = self
            .bridge_post("/api/v1/bridge/credits/arm")
            .map_err(|_| ReserveAttemptError::Unavailable)?
            .json(&serde_json::json!({
                "orgId": platform_org.as_uuid(),
                "userId": platform_user.as_uuid(),
                "product": PRODUCT,
                "messageId": message_id,
                "attemptId": attempt_id,
                "reservationId": reservation_id,
            }))
            .send()
            .await
            .map_err(|_| ReserveAttemptError::Unavailable)?;
        match response.status() {
            StatusCode::OK => {
                let body = response
                    .json::<ArmResponse>()
                    .await
                    .map_err(|_| ReserveAttemptError::Unavailable)?;
                tracing::debug!(replayed = body.replayed, "platform AI hold armed");
                Ok(body.armed)
            }
            StatusCode::NOT_FOUND => Err(ReserveAttemptError::NotMember),
            StatusCode::CONFLICT | StatusCode::UNPROCESSABLE_ENTITY => {
                Err(ReserveAttemptError::Conflict)
            }
            _ => Err(ReserveAttemptError::Unavailable),
        }
    }

    async fn reserve_attempt(
        &self,
        platform_user: PlatformUserId,
        platform_org: PlatformOrgId,
        message_id: Uuid,
        attempt_id: Uuid,
        max_provider_cost_micros: u64,
        max_tokens: u64,
        pricing: HoldPricing,
        allow_shortfall: bool,
    ) -> Result<AttemptHold, ReserveAttemptError> {
        let mut body = serde_json::json!({
            "orgId": platform_org.as_uuid(),
            "userId": platform_user.as_uuid(),
            "product": PRODUCT,
            "messageId": message_id,
            "attemptId": attempt_id,
            "maxProviderCostMicros": max_provider_cost_micros.to_string(),
            "maxTokens": max_tokens.to_string(),
        });
        // Sent only for research, so an AI hold's request is as before.
        if pricing == HoldPricing::AtCost {
            body["pricing"] = serde_json::json!("at_cost");
        }
        // Sent only when asked for, so other holds' requests are as before:
        // the platform then holds the quote into the organization's negative
        // cap (refused under its floor). One that predates it ignores it.
        if allow_shortfall {
            body["allowShortfall"] = serde_json::json!(true);
        }
        let response = self
            .bridge_post("/api/v1/bridge/credits/reserve")
            .map_err(|_| ReserveAttemptError::Unavailable)?
            .json(&body)
            .send()
            .await
            .map_err(|_| ReserveAttemptError::Unavailable)?;
        match response.status() {
            StatusCode::OK => {
                let hold: ReserveResponse = response
                    .json()
                    .await
                    .map_err(|_| ReserveAttemptError::Unavailable)?;
                match hold {
                    // Listed staff: the platform held nothing. The workspace
                    // confirms staff and funds it against the staff cap.
                    ReserveResponse {
                        unbilled: true,
                        reservation_id: None,
                        amount_minor: None,
                        quoted_amount_minor: None,
                        replayed: None,
                    } => Ok(AttemptHold::Unbilled {
                        organization_id: platform_org.as_uuid(),
                    }),
                    ReserveResponse {
                        unbilled: false,
                        reservation_id: Some(reservation_id),
                        amount_minor: Some(amount_minor),
                        quoted_amount_minor,
                        replayed: Some(replayed),
                    } => {
                        let amount_minor: u64 = amount_minor
                            .parse()
                            .map_err(|_| ReserveAttemptError::Unavailable)?;
                        let quoted = quoted_amount_minor
                            .map(|quoted| quoted.parse::<u64>())
                            .transpose()
                            .map_err(|_| ReserveAttemptError::Unavailable)?;
                        // A hold is positive and always the whole quote: an
                        // attempt never runs on less than its bound.
                        if amount_minor == 0 || quoted.is_some_and(|quoted| quoted != amount_minor)
                        {
                            return Err(ReserveAttemptError::Conflict);
                        }
                        Ok(AttemptHold::Held(AttemptReservation {
                            reservation_id,
                            organization_id: platform_org.as_uuid(),
                            amount_minor,
                            replayed,
                        }))
                    }
                    _ => Err(ReserveAttemptError::Conflict),
                }
            }
            StatusCode::NOT_FOUND => Err(ReserveAttemptError::NotMember),
            // 402 is a refusal the person sees: no credit, or the monthly
            // limit on AI holds (`ai_limit_reached`).
            StatusCode::PAYMENT_REQUIRED => {
                let error = error_body(response).await;
                let code = error.as_ref().map(|error| error.code.as_str());
                tracing::warn!(
                    code = code.unwrap_or("none"),
                    max_provider_cost_micros,
                    "platform refused an AI attempt hold"
                );
                let busy = error.as_ref().is_some_and(|error| {
                    error.message.to_lowercase().contains(CALLS_IN_FLIGHT_MARK)
                });
                Err(match code {
                    Some("ai_limit_reached") => ReserveAttemptError::LimitReached,
                    _ if busy => ReserveAttemptError::Busy,
                    _ => ReserveAttemptError::Denied,
                })
            }
            StatusCode::CONFLICT => Err(match error_code(response).await.as_deref() {
                Some("prepaid_off") => {
                    tracing::error!("the platform has prepaid AI off; refusing AI work");
                    ReserveAttemptError::PrepaidOff
                }
                _ => ReserveAttemptError::Conflict,
            }),
            StatusCode::UNPROCESSABLE_ENTITY => Err(ReserveAttemptError::Conflict),
            _ => Err(ReserveAttemptError::Unavailable),
        }
    }
}

/// Charge batches over MacroDB's `ai_usage`.
pub struct PgChargeBatches {
    pool: PgPool,
    /// Models whose chat messages the platform may price as standard, as
    /// recorded in `ai_usage.model`; a dated variant (`<id>-20251001`)
    /// matches its id. Empty: every line is premium (cost plus the fee), so
    /// turning the rate card on cannot raise prices before a standard model
    /// is chosen.
    standard_models: Vec<String>,
    /// Per-message lines and the quiet wait that keeps a message in one
    /// batch (`AMALGAMENT_PER_MESSAGE_LINES`, off by default): the wait delays
    /// chat charges by about four minutes, which widens how far a balance can
    /// run below zero, so it goes on together with the platform's rate card.
    per_message: bool,
    /// When unpriced usage was last logged, so the 60-second worker names
    /// each unpriced model about once an hour, not every pass.
    unpriced_logged: std::sync::Arc<std::sync::Mutex<Option<std::time::Instant>>>,
}

/// How often unpriced usage is logged.
const UNPRICED_LOG_EVERY: std::time::Duration = std::time::Duration::from_secs(3600);

impl PgChargeBatches {
    /// Per-message lines off and no standard models: batches as before
    /// lines existed.
    pub fn new(pool: PgPool) -> Self {
        Self::with_settings(pool, false, Vec::new())
    }

    /// From the service configuration: `AMALGAMENT_PER_MESSAGE_LINES` and
    /// `AMALGAMENT_STANDARD_AI_MODELS`.
    pub fn with_settings(pool: PgPool, per_message: bool, standard_models: Vec<String>) -> Self {
        Self {
            pool,
            standard_models,
            per_message,
            unpriced_logged: Default::default(),
        }
    }

    /// Per-message lines on, with the standard models given rather than read
    /// from the environment.
    pub fn with_standard_models(pool: PgPool, standard_models: Vec<String>) -> Self {
        Self::with_settings(pool, true, standard_models)
    }

    /// Each batch's lines: one per chat message, and one for every call that
    /// serves no message, together. A message is standard only when every
    /// call is a chat call on a standard model; otherwise its line is priced
    /// at cost plus the fee.
    async fn lines(&self, batches: &[Uuid]) -> Result<Vec<(Uuid, ChargeLine)>, BridgeError> {
        let rows = sqlx::query!(
            r#"
            WITH rows AS (
                SELECT usage.amalgament_charge_batch_id AS batch_id,
                       -- Calls outside a chat message share one line (NULL).
                       CASE WHEN usage.feature = 'chat' THEN usage.request_id END AS line_id,
                       (usage.feature = 'chat'
                        AND usage.request_id IS NOT NULL
                        AND EXISTS (
                            SELECT 1 FROM unnest($2::text[]) AS m(model)
                            WHERE usage.model = m.model OR usage.model LIKE m.model || '-%'
                        )) AS standard,
                       usage.input_tokens,
                       usage.cache_read_input_tokens + usage.cache_write_input_tokens AS cached,
                       usage.output_tokens,
                       CEIL(COALESCE(usage.total, 0)::numeric * 1000000)::bigint AS micros
                FROM ai_usage AS usage
                WHERE usage.amalgament_charge_batch_id = ANY($1)
            )
            SELECT batch_id AS "batch_id!",
                   bool_and(standard) AS "standard!",
                   SUM(input_tokens)::bigint AS "input_tokens!",
                   SUM(cached)::bigint AS "cached!",
                   SUM(output_tokens)::bigint AS "output_tokens!",
                   SUM(micros)::bigint AS "micros!"
            FROM rows
            GROUP BY batch_id, line_id
            ORDER BY batch_id, line_id NULLS LAST
            "#,
            batches,
            &self.standard_models,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        Ok(rows
            .into_iter()
            .map(|row| {
                (
                    row.batch_id,
                    ChargeLine {
                        tier: if row.standard {
                            ChargeTier::Standard
                        } else {
                            ChargeTier::Premium
                        },
                        input_tokens: row.input_tokens,
                        cached_input_tokens: row.cached,
                        output_tokens: row.output_tokens,
                        cost_micros: row.micros,
                    },
                )
            })
            .collect())
    }

    /// Close one organization's unbatched counted usage into a new batch,
    /// in one statement. Rows another closer holds are skipped, never
    /// waited on, so concurrent replicas take disjoint rows.
    /// Close one batch for `org`: its AI usage, or with `actions` its agent
    /// actions, never both.
    async fn close_batch(
        &self,
        org: Uuid,
        team: Uuid,
        billable: Option<&[String]>,
        actions: bool,
    ) -> Result<bool, BridgeError> {
        let created = sqlx::query_scalar!(
            r#"
            WITH candidates AS (
                SELECT usage.id, usage.request_id, usage.feature, usage.created_at
                FROM ai_usage AS usage
                JOIN amalgament_user_link AS ul ON ul.macro_user_id = usage.user_id
                JOIN team_user AS tu ON tu.user_id = ul.macro_user_id AND tu.team_id = $3
                WHERE usage.count_usage = TRUE
                  AND usage.amalgament_charge_batch_id IS NULL
                  -- Listed staff's own usage is never billed (marked per pass).
                  AND NOT usage.amalgament_unbilled
                  -- Only people the pass confirmed are not staff, when given.
                  AND ($7::text[] IS NULL OR usage.user_id = ANY($7::text[]))
                  AND usage.created_at < NOW() - make_interval(secs => $4)
                  -- A message the prepaid journal funds is charged by its
                  -- settlement, never again here.
                  AND NOT EXISTS (
                      SELECT 1 FROM ai_platform_attempt_funding AS funded
                      WHERE funded.run_id = usage.request_id
                  )
                  -- A chat message waits until it has gone quiet, so all of
                  -- its calls land in one batch and it is priced once.
                  AND (usage.request_id IS NULL OR NOT EXISTS (
                      SELECT 1 FROM ai_usage AS recent
                      WHERE recent.request_id = usage.request_id
                        AND recent.created_at >= NOW() - make_interval(secs => $5)
                  ))
                  -- An unpriced call (usage but no total) is never charged
                  -- as zero: it waits, with its whole chat message, until a
                  -- price is set and set_pricing recomputes it.
                  AND NOT (usage.total IS NULL AND (
                      usage.input_tokens + usage.output_tokens + usage.cache_read_input_tokens
                          + usage.cache_write_input_tokens > 0
                      OR COALESCE(usage.audio_seconds, 0) > 0
                      OR COALESCE(usage.provider_credits, 0) > 0
                  ))
                  AND (usage.request_id IS NULL OR NOT EXISTS (
                      SELECT 1 FROM ai_usage AS unpriced
                      WHERE unpriced.request_id = usage.request_id
                        AND unpriced.total IS NULL
                        AND (unpriced.input_tokens + unpriced.output_tokens
                                 + unpriced.cache_read_input_tokens
                                 + unpriced.cache_write_input_tokens > 0
                             OR COALESCE(unpriced.audio_seconds, 0) > 0
                             OR COALESCE(unpriced.provider_credits, 0) > 0)
                  ))
            ), messages AS (
                -- At most $6 chat messages a batch, oldest first, so its
                -- lines fit the platform's request; the rest wait a pass.
                SELECT request_id FROM candidates
                WHERE feature = 'chat' AND request_id IS NOT NULL
                GROUP BY request_id
                ORDER BY MIN(created_at), request_id
                LIMIT $6
            ), picked AS (
                -- AI usage and agent actions never share a batch: a prepaid
                -- platform refuses a batch carrying AI, which would leave
                -- its actions uncharged for good. $8 picks which this is.
                SELECT usage.id,
                       CEIL(COALESCE(usage.total, 0)::numeric * 1000000)::bigint AS micros
                FROM ai_usage AS usage
                WHERE NOT $8::bool AND usage.id IN (
                    SELECT id FROM candidates
                    WHERE NOT (feature = 'chat' AND request_id IS NOT NULL)
                       OR request_id IN (SELECT request_id FROM messages)
                )
                FOR UPDATE OF usage SKIP LOCKED
            ), picked_actions AS (
                -- Charged agent actions, batched with the AI usage.
                SELECT action.id, action.writes, action.bulk_units, action.import_units,
                       action.outside_calls, action.outside_premium_calls
                FROM amalgament_agent_action AS action
                WHERE $8::bool AND action.platform_org_id = $2
                  AND action.amalgament_charge_batch_id IS NULL
                  -- Only actions whose tool succeeded are charged.
                  AND action.settled_at IS NOT NULL
                  AND action.created_at < NOW() - make_interval(secs => $4)
                FOR UPDATE OF action SKIP LOCKED
            ), batch AS (
                INSERT INTO amalgament_ai_charge_batch
                    (id, platform_org_id, cost_micros, calls, writes, bulk_units, import_units,
                     outside_calls, outside_premium_calls)
                SELECT $1, $2,
                       (SELECT COALESCE(SUM(micros), 0) FROM picked),
                       (SELECT COUNT(*) FROM picked) + (SELECT COUNT(*) FROM picked_actions),
                       (SELECT COALESCE(SUM(writes), 0) FROM picked_actions),
                       (SELECT COALESCE(SUM(bulk_units), 0) FROM picked_actions),
                       (SELECT COALESCE(SUM(import_units), 0) FROM picked_actions),
                       (SELECT COALESCE(SUM(outside_calls), 0) FROM picked_actions),
                       (SELECT COALESCE(SUM(outside_premium_calls), 0) FROM picked_actions)
                WHERE (SELECT COUNT(*) FROM picked) + (SELECT COUNT(*) FROM picked_actions) > 0
                RETURNING id
            ), taken AS (
                UPDATE ai_usage
                SET amalgament_charge_batch_id = batch.id
                FROM batch, picked
                WHERE ai_usage.id = picked.id
                RETURNING 1
            ), taken_actions AS (
                UPDATE amalgament_agent_action
                SET amalgament_charge_batch_id = batch.id
                FROM batch, picked_actions
                WHERE amalgament_agent_action.id = picked_actions.id
                RETURNING 1
            )
            SELECT COUNT(*) AS "count!" FROM batch
            "#,
            Uuid::now_v7(),
            org,
            team,
            BATCH_MIN_AGE_SECONDS,
            if self.per_message {
                REQUEST_QUIET_SECONDS
            } else {
                0.0
            },
            MESSAGES_PER_BATCH,
            billable as Option<&[String]>,
            actions,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        Ok(created > 0)
    }
}

impl PgChargeBatches {
    /// Name every model with counted usage that has no price and so waits
    /// out of every charge batch. Each one is AI given away until priced.
    async fn log_unpriced(&self) {
        {
            let Ok(mut last) = self.unpriced_logged.lock() else {
                return;
            };
            if last.is_some_and(|at| at.elapsed() < UNPRICED_LOG_EVERY) {
                return;
            }
            *last = Some(std::time::Instant::now());
        }
        let rows = sqlx::query!(
            r#"
            SELECT model, COUNT(*) AS "calls!"
            FROM ai_usage
            WHERE count_usage = TRUE
              AND amalgament_charge_batch_id IS NULL
              AND total IS NULL
              AND (input_tokens + output_tokens + cache_read_input_tokens
                       + cache_write_input_tokens > 0
                   OR COALESCE(audio_seconds, 0) > 0
                   OR COALESCE(provider_credits, 0) > 0)
            GROUP BY model
            ORDER BY COUNT(*) DESC, model
            LIMIT 50
            "#
        )
        .fetch_all(&self.pool)
        .await;
        match rows {
            Ok(rows) => {
                for row in rows {
                    tracing::error!(
                        model = %row.model,
                        calls = row.calls,
                        "counted AI usage has no price and is held out of charges"
                    );
                }
            }
            Err(error) => tracing::warn!(error = ?error, "listing unpriced AI usage failed"),
        }
    }
}

impl ChargeBatches for PgChargeBatches {
    async fn close_batches(&self, billable: Option<&[String]>) -> Result<usize, BridgeError> {
        // An action whose tool never reported back (a cancelled call, a
        // replica that died) is never charged, and stops counting as pending
        // after 15 minutes; drop it after six hours, well past any tool run.
        sqlx::query!(
            r#"
            DELETE FROM amalgament_agent_action
            WHERE settled_at IS NULL AND amalgament_charge_batch_id IS NULL
              AND created_at < NOW() - interval '6 hours'
            "#
        )
        .execute(&self.pool)
        .await
        .inspect_err(
            |error| tracing::warn!(error = ?error, "dropping abandoned agent actions failed"),
        )
        .ok();
        let links = sqlx::query!(
            r#"SELECT platform_org_id, macro_team_id FROM amalgament_team_link ORDER BY platform_org_id"#
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        self.log_unpriced().await;
        let mut created = 0;
        for link in links {
            // AI usage and agent actions in separate batches.
            for actions in [false, true] {
                match self
                    .close_batch(link.platform_org_id, link.macro_team_id, billable, actions)
                    .await
                {
                    Ok(true) => created += 1,
                    Ok(false) => {}
                    // One organization's failure never holds up the others.
                    Err(error) => tracing::warn!(
                        error = ?error,
                        org_id = %link.platform_org_id,
                        actions,
                        "closing an AI charge batch failed"
                    ),
                }
            }
        }
        Ok(created)
    }

    async fn open_usage_people(
        &self,
    ) -> Result<Vec<(PlatformUserId, PlatformOrgId, MacroUserIdStr<'static>)>, BridgeError> {
        let rows = sqlx::query!(
            r#"
            SELECT DISTINCT ul.platform_user_id AS "platform_user_id!",
                   tl.platform_org_id AS "platform_org_id!",
                   ul.macro_user_id AS "macro_user_id!"
            FROM ai_usage AS usage
            JOIN amalgament_user_link AS ul ON ul.macro_user_id = usage.user_id
            JOIN team_user AS tu ON tu.user_id = ul.macro_user_id
            JOIN amalgament_team_link AS tl ON tl.macro_team_id = tu.team_id
            WHERE usage.count_usage = TRUE
              AND usage.amalgament_charge_batch_id IS NULL
              AND NOT usage.amalgament_unbilled
            "#
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        rows.into_iter()
            .map(|row| {
                Ok((
                    PlatformUserId::new(row.platform_user_id).ok_or(BridgeError::Unavailable)?,
                    PlatformOrgId::new(row.platform_org_id).ok_or(BridgeError::Unavailable)?,
                    MacroUserIdStr::parse_from_str(&row.macro_user_id)
                        .map(macro_user_id::cowlike::CowLike::into_owned)
                        .map_err(|_| BridgeError::Unavailable)?,
                ))
            })
            .collect()
    }

    async fn mark_unbilled(&self, user: &MacroUserIdStr<'static>) -> Result<u64, BridgeError> {
        let marked = sqlx::query!(
            r#"
            UPDATE ai_usage SET amalgament_unbilled = TRUE
            WHERE user_id = $1
              AND amalgament_charge_batch_id IS NULL
              AND NOT amalgament_unbilled
            "#,
            user.as_ref(),
        )
        .execute(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        Ok(marked.rows_affected())
    }

    async fn uncharged(&self) -> Result<Vec<ChargeBatch>, BridgeError> {
        let rows = sqlx::query!(
            r#"
            SELECT id, platform_org_id, cost_micros, calls, writes, bulk_units, import_units,
                   outside_calls, outside_premium_calls
            FROM amalgament_ai_charge_batch
            WHERE charged_at IS NULL
            -- Never tried first, then the least recently tried: a batch the
            -- platform keeps holding cannot starve the others.
            ORDER BY last_attempt_at NULLS FIRST, created_at, id
            LIMIT $1
            "#,
            UNCHARGED_PER_PASS,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
        let mut lines = if self.per_message {
            self.lines(&ids).await?
        } else {
            Vec::new()
        };
        rows.into_iter()
            .map(|row| {
                let mine: Vec<ChargeLine> = lines
                    .extract_if(.., |(batch, _)| *batch == row.id)
                    .map(|(_, line)| line)
                    .collect();
                // A batch whose lines no longer add up to its cost (a row
                // repriced after batching) is posted without lines, so the
                // platform charges it at cost plus the fee.
                let sum: i64 = mine.iter().map(|line| line.cost_micros).sum();
                Ok(ChargeBatch {
                    id: row.id,
                    org: PlatformOrgId::new(row.platform_org_id).ok_or(BridgeError::Unavailable)?,
                    cost_micros: row.cost_micros,
                    calls: row.calls,
                    actions: ActionUnits {
                        writes: row.writes,
                        bulk_units: row.bulk_units,
                        import_units: row.import_units,
                        outside_calls: row.outside_calls,
                        outside_premium_calls: row.outside_premium_calls,
                    },
                    lines: if sum == row.cost_micros && mine.len() <= MAX_LINES {
                        mine
                    } else {
                        Vec::new()
                    },
                })
            })
            .collect()
    }

    async fn batch_models(&self, batch: Uuid) -> Result<Vec<(String, i64, i64)>, BridgeError> {
        let rows = sqlx::query!(
            r#"
            SELECT model AS "model!", COUNT(*) AS "calls!",
                   COALESCE(SUM(CEIL(COALESCE(total, 0)::numeric * 1000000)), 0)::bigint AS "cost_micros!"
            FROM ai_usage WHERE amalgament_charge_batch_id = $1
            GROUP BY model ORDER BY model
            "#,
            batch,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        Ok(rows
            .into_iter()
            .map(|row| (row.model, row.calls, row.cost_micros))
            .collect())
    }

    async fn mark_attempted(&self, batch: Uuid, refused: bool) -> Result<(), BridgeError> {
        sqlx::query!(
            r#"
            UPDATE amalgament_ai_charge_batch
            SET last_attempt_at = NOW(),
                failed_attempts = failed_attempts + CASE WHEN $2 THEN 1 ELSE 0 END
            WHERE id = $1 AND charged_at IS NULL
            RETURNING failed_attempts, platform_org_id
            "#,
            batch,
            refused,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?
        .filter(|row| is_stuck(refused, row.failed_attempts))
        .inspect(|row| {
            // Stuck: its organization counts it as pending, so its AI stays
            // refused until an operator clears the cause.
            tracing::error!(
                batch_id = %batch,
                org_id = %row.platform_org_id,
                failed_attempts = row.failed_attempts,
                "AI charge batch stuck: the platform keeps refusing it; needs an operator"
            );
        });
        Ok(())
    }

    async fn mark_charged(&self, batch: Uuid, charged_minor: i64) -> Result<(), BridgeError> {
        sqlx::query!(
            r#"
            UPDATE amalgament_ai_charge_batch
            SET charged_at = NOW(), charged_minor = $2
            WHERE id = $1 AND charged_at IS NULL
            "#,
            batch,
            charged_minor,
        )
        .execute(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        Ok(())
    }
}

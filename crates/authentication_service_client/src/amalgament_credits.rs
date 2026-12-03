//! Whether a linked workspace user's platform organization may spend credits
//! on AI. The authentication service owns the platform bridge and its key.

#[cfg(test)]
mod test;

use crate::AuthServiceClient;
use crate::ai_billing::error_for_status;
use crate::error::{AuthServiceClientError, GenericErrorResponse};
use uuid::Uuid;

/// The platform's durable hold, returned through the authentication service.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReservedAiAttempt {
    pub reservation_id: Uuid,
    pub organization_id: Uuid,
    pub amount_minor: u64,
    pub replayed: bool,
}

/// The answer of `POST /internal/amalgament/credits/reserve`.
///
/// On the wire: a hold (`{"reservationId": .., "organizationId": ..,
/// "amountMinor": .., "replayed": ..}`), or `{"unbilled": true,
/// "organizationId": ..}` when the platform answers that the person is listed
/// staff and holds nothing. An unbilled answer carries no hold id: the caller
/// must confirm the person is listed staff and fund the attempt against the
/// staff daily cap itself, never on this answer alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiAttemptReceipt {
    /// The platform holds credit for the attempt.
    Held(ReservedAiAttempt),
    /// The platform held nothing: it answered the person as listed staff.
    Unbilled {
        /// The organization the person works in, for the record only.
        organization_id: Uuid,
    },
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReserveAnswer {
    #[serde(default)]
    unbilled: bool,
    organization_id: Uuid,
    reservation_id: Option<Uuid>,
    amount_minor: Option<u64>,
    replayed: Option<bool>,
}

impl TryFrom<ReserveAnswer> for AiAttemptReceipt {
    type Error = &'static str;

    fn try_from(answer: ReserveAnswer) -> Result<Self, Self::Error> {
        match answer {
            ReserveAnswer {
                unbilled: true,
                organization_id,
                reservation_id: None,
                amount_minor: None,
                replayed: None,
            } => Ok(Self::Unbilled { organization_id }),
            ReserveAnswer {
                unbilled: false,
                organization_id,
                reservation_id: Some(reservation_id),
                amount_minor: Some(amount_minor),
                replayed: Some(replayed),
            } => Ok(Self::Held(ReservedAiAttempt {
                reservation_id,
                organization_id,
                amount_minor,
                replayed,
            })),
            // Unbilled with a hold, or a hold missing a field, is never read
            // as either.
            _ => Err("inconsistent reserve answer"),
        }
    }
}

/// Listed staff's own budget, from `POST /internal/amalgament/staff/check`:
/// who they are on the platform and the daily cap their own cost is held to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StaffBudget {
    /// The platform user every account of theirs (links and seats) shares;
    /// their daily cost is kept under it.
    pub platform_user_id: Uuid,
    /// `AMALGAMENT_STAFF_DAILY_CAP_USD`, in micro-dollars.
    pub daily_cap_micros: u64,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct StaffCheckAnswer {
    staff: bool,
    platform_user_id: Option<Uuid>,
    daily_cap_micros: Option<String>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ReserveAttemptRequest<'a> {
    user_id: &'a str,
    message_id: Uuid,
    attempt_id: Uuid,
    max_provider_cost_micros: String,
    max_tokens: String,
    /// Sent only when it decides the hold's pricing (research at cost).
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<&'a str>,
    /// Sent only when set: the platform holds the full quote while it fits
    /// the organization's available credit plus its negative cap.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    allow_shortfall: bool,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ArmAttemptRequest<'a> {
    user_id: &'a str,
    organization_id: Uuid,
    message_id: Uuid,
    attempt_id: Uuid,
    reservation_id: Uuid,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ReleaseAttemptRequest {
    organization_id: Uuid,
    message_id: Uuid,
    attempt_id: Uuid,
    reservation_id: Uuid,
}

/// Whether the platform changed a previously held reservation to released.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
pub struct ReleasedAiAttempt {
    pub released: bool,
}

/// Platform price tier selected by the trusted message owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettleAiMessageTier {
    Standard,
    Premium,
}

/// Aggregated, verified provider usage for one completed message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettleAiMessageLine {
    pub tier: SettleAiMessageTier,
    pub input_tokens: u64,
    pub cached_input_tokens: u64,
    pub output_tokens: u64,
    pub provider_cost_micros: u64,
}

/// One provider attempt of a message, as recorded: the model id usage is
/// recorded under (`claude-haiku-4-5`, or `openrouter/<vendor>/<model>`
/// through OpenRouter) and whether it served chat. The authentication
/// service decides the message's price tier from these against its one
/// standard-model list, the same list its batch lines use.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SettleAiAttemptModel {
    pub model: String,
    pub chat: bool,
}

/// One finished attempt's verified usage, sent to lower its hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrimAiAttemptUsage {
    pub input_tokens: u64,
    pub cached_input_tokens: u64,
    pub output_tokens: u64,
    pub provider_cost_micros: u64,
}

/// The hold after a trim: lowered, raised to an attempt that cost more
/// than its hold (a platform that trues holds up), or left as it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrimmedAiAttempt {
    pub amount_minor: u64,
    /// The trim lowered the hold.
    pub trimmed: bool,
    /// The trim raised the hold; never from an older platform.
    pub raised: bool,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct TrimAttemptRequest<'a> {
    organization_id: Uuid,
    message_id: Uuid,
    attempt_id: Uuid,
    reservation_id: Uuid,
    attempt: TrimAttemptLineRequest<'a>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct TrimAttemptLineRequest<'a> {
    input_tokens: String,
    cached_input_tokens: String,
    output_tokens: String,
    provider_cost_micros: String,
    model: &'a SettleAiAttemptModel,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct TrimAttemptResponse {
    amount_minor: String,
    trimmed: bool,
    #[serde(default)]
    raised: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettledAiMessage {
    pub charged_minor: u64,
    pub replayed: bool,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct SettleMessageRequest<'a> {
    organization_id: Uuid,
    message_id: Uuid,
    reservation_ids: &'a [Uuid],
    message: SettleMessageLineRequest<'a>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct SettleMessageLineRequest<'a> {
    tier: &'static str,
    input_tokens: String,
    cached_input_tokens: String,
    output_tokens: String,
    provider_cost_micros: String,
    attempts: &'a [SettleAiAttemptModel],
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettleMessageResponse {
    charged_minor: String,
    replayed: bool,
}

#[derive(serde::Deserialize)]
pub struct ArmedAiAttempt {
    pub armed: bool,
    /// The hold was already armed by an earlier call.
    #[serde(default)]
    pub replayed: bool,
}

/// Why the platform refuses a linked user's AI spend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlatformCreditDenial {
    /// The organization's balance is at or below the platform's floor.
    NoCredit,
    /// A spend limit on the organization is exhausted.
    LimitReached,
    /// The person is no longer a member of the organization, or their
    /// workspace team is no longer linked to it.
    NotMember,
    /// The platform takes AI only against per-attempt prepaid holds
    /// (`PRODUCT_AI_PREPAID`); a balance check cannot admit it.
    PrepaidRequired,
    /// A charged agent or outside action, while the platform does not charge
    /// them yet (`PRODUCT_AGENT_ACTIONS` off): refused, not run unbilled.
    NotChargedYet,
    /// A staff support seat's writes in this workspace reached today's
    /// backstop. Staff writes are never charged; this only stops a loop.
    StaffLimitReached,
    /// Support not on the platform's unlimited staff list has no budget: no
    /// AI and no outside calls (owner decision 2026-11-12).
    SupportNoBudget,
}

/// The answer of `POST /internal/amalgament/credits/check`.
///
/// On the wire: `{"linked": false}`, `{"linked": true, "allowed": true}` or
/// `{"linked": true, "allowed": false, "reason": "no_credit"}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(into = "CreditCheckBody", try_from = "CreditCheckBody")]
pub enum PlatformCreditCheck {
    /// The user is outside the platform bridge; workspace rules apply.
    NotLinked,
    /// The organization may spend.
    Allowed,
    /// The organization may not spend.
    Denied(PlatformCreditDenial),
}

#[derive(serde::Serialize, serde::Deserialize)]
struct CreditCheckBody {
    linked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    allowed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<PlatformCreditDenial>,
}

impl From<PlatformCreditCheck> for CreditCheckBody {
    fn from(check: PlatformCreditCheck) -> Self {
        let (linked, allowed, reason) = match check {
            PlatformCreditCheck::NotLinked => (false, None, None),
            PlatformCreditCheck::Allowed => (true, Some(true), None),
            PlatformCreditCheck::Denied(reason) => (true, Some(false), Some(reason)),
        };
        Self {
            linked,
            allowed,
            reason,
        }
    }
}

impl TryFrom<CreditCheckBody> for PlatformCreditCheck {
    type Error = &'static str;

    fn try_from(body: CreditCheckBody) -> Result<Self, Self::Error> {
        match (body.linked, body.allowed, body.reason) {
            (false, None, None) => Ok(Self::NotLinked),
            (true, Some(true), None) => Ok(Self::Allowed),
            (true, Some(false), Some(reason)) => Ok(Self::Denied(reason)),
            _ => Err("inconsistent credit check"),
        }
    }
}

/// The answer of `POST /internal/amalgament/imports/check`: whether the
/// person's organization has ever bought credits, which lifts its free import
/// allowance.
///
/// On the wire: `{"linked": false}` or `{"linked": true, "purchased": true}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(into = "ImportCheckBody", try_from = "ImportCheckBody")]
pub enum PlatformImportCheck {
    /// The user is outside the platform bridge; no free allowance applies.
    NotLinked,
    /// The organization has bought credits.
    Purchased,
    /// The organization has never bought credits (promotions do not count),
    /// or the person is no longer a member.
    NotPurchased,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ImportCheckBody {
    linked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    purchased: Option<bool>,
}

impl From<PlatformImportCheck> for ImportCheckBody {
    fn from(check: PlatformImportCheck) -> Self {
        let (linked, purchased) = match check {
            PlatformImportCheck::NotLinked => (false, None),
            PlatformImportCheck::Purchased => (true, Some(true)),
            PlatformImportCheck::NotPurchased => (true, Some(false)),
        };
        Self { linked, purchased }
    }
}

impl TryFrom<ImportCheckBody> for PlatformImportCheck {
    type Error = &'static str;

    fn try_from(body: ImportCheckBody) -> Result<Self, Self::Error> {
        match (body.linked, body.purchased) {
            (false, None) => Ok(Self::NotLinked),
            (true, Some(true)) => Ok(Self::Purchased),
            (true, Some(false)) => Ok(Self::NotPurchased),
            _ => Err("inconsistent import check"),
        }
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ImportLimitRequest<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    user_id: Option<&'a str>,
    limit: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    app: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    calls: Option<u64>,
}

/// How a tripped import limit's alert went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportLimitAlertOutcome {
    /// The operator was emailed.
    Emailed,
    /// Accepted, but no email went out: already sent today, mail is off, or
    /// the person has no platform organization.
    NotEmailed,
    /// The request was refused as it stands; sending it again cannot help.
    Rejected,
}

#[derive(serde::Deserialize)]
struct ImportLimitAnswer {
    alerted: bool,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct CreditCheckRequest<'a> {
    user_id: &'a str,
}

impl AuthServiceClient {
    /// Settle the exact holds of a completed message; a matching replay returns the first charge.
    /// `attempts` names each attempt's recorded model, from which the
    /// authentication service decides the price tier; `line.tier` is only
    /// what an older authentication service uses. Without attempts the
    /// message is premium.
    #[tracing::instrument(skip_all, err)]
    pub async fn amalgament_settle_ai_message(
        &self,
        organization_id: Uuid,
        message_id: Uuid,
        reservation_ids: &[Uuid],
        line: SettleAiMessageLine,
        attempts: &[SettleAiAttemptModel],
    ) -> Result<SettledAiMessage, AuthServiceClientError> {
        let res = self
            .client
            .post(format!("{}/internal/amalgament/credits/settle", self.url))
            .json(&SettleMessageRequest {
                organization_id,
                message_id,
                reservation_ids,
                message: SettleMessageLineRequest {
                    tier: match line.tier {
                        SettleAiMessageTier::Standard => "standard",
                        SettleAiMessageTier::Premium => "premium",
                    },
                    input_tokens: line.input_tokens.to_string(),
                    cached_input_tokens: line.cached_input_tokens.to_string(),
                    output_tokens: line.output_tokens.to_string(),
                    provider_cost_micros: line.provider_cost_micros.to_string(),
                    attempts,
                },
            })
            .send()
            .await
            .map_err(|e| AuthServiceClientError::RequestBuildError {
                details: e.to_string(),
            })?;
        match res.status() {
            reqwest::StatusCode::OK => {
                let body: SettleMessageResponse = res.json().await.map_err(|e| {
                    AuthServiceClientError::Generic(GenericErrorResponse {
                        message: e.to_string(),
                    })
                })?;
                Ok(SettledAiMessage {
                    charged_minor: body.charged_minor.parse().map_err(|_| {
                        AuthServiceClientError::Generic(GenericErrorResponse {
                            message: "invalid platform charge".to_owned(),
                        })
                    })?,
                    replayed: body.replayed,
                })
            }
            reqwest::StatusCode::BAD_REQUEST
            | reqwest::StatusCode::CONFLICT
            | reqwest::StatusCode::UNPROCESSABLE_ENTITY => Err(AuthServiceClientError::Conflict),
            _ => Err(error_for_status(res).await),
        }
    }

    /// Lower an armed hold to what its finished attempt can add to the
    /// message's price, so a long turn is held at what it used rather than
    /// at every attempt's worst case. The platform only ever lowers a hold.
    /// `model` decides the attempt's price tier, as at settlement.
    #[tracing::instrument(skip_all, err)]
    pub async fn amalgament_trim_ai_attempt(
        &self,
        organization_id: Uuid,
        message_id: Uuid,
        attempt_id: Uuid,
        reservation_id: Uuid,
        usage: TrimAiAttemptUsage,
        model: &SettleAiAttemptModel,
    ) -> Result<TrimmedAiAttempt, AuthServiceClientError> {
        let res = self
            .client
            .post(format!("{}/internal/amalgament/credits/trim", self.url))
            .json(&TrimAttemptRequest {
                organization_id,
                message_id,
                attempt_id,
                reservation_id,
                attempt: TrimAttemptLineRequest {
                    input_tokens: usage.input_tokens.to_string(),
                    cached_input_tokens: usage.cached_input_tokens.to_string(),
                    output_tokens: usage.output_tokens.to_string(),
                    provider_cost_micros: usage.provider_cost_micros.to_string(),
                    model,
                },
            })
            .send()
            .await
            .map_err(|e| AuthServiceClientError::RequestBuildError {
                details: e.to_string(),
            })?;
        match res.status() {
            reqwest::StatusCode::OK => {
                let body: TrimAttemptResponse = res.json().await.map_err(|e| {
                    AuthServiceClientError::Generic(GenericErrorResponse {
                        message: e.to_string(),
                    })
                })?;
                Ok(TrimmedAiAttempt {
                    amount_minor: body.amount_minor.parse().map_err(|_| {
                        AuthServiceClientError::Generic(GenericErrorResponse {
                            message: "invalid platform hold".to_owned(),
                        })
                    })?,
                    trimmed: body.trimmed,
                    raised: body.raised,
                })
            }
            reqwest::StatusCode::BAD_REQUEST
            | reqwest::StatusCode::CONFLICT
            | reqwest::StatusCode::UNPROCESSABLE_ENTITY => Err(AuthServiceClientError::Conflict),
            _ => Err(error_for_status(res).await),
        }
    }

    /// Arm an already persisted provisional hold before provider execution.
    /// Membership may have changed; the platform checks the hold's original actor.
    #[tracing::instrument(skip(self, user_id), err)]
    pub async fn amalgament_arm_ai_attempt(
        &self,
        user_id: &str,
        organization_id: Uuid,
        message_id: Uuid,
        attempt_id: Uuid,
        reservation_id: Uuid,
    ) -> Result<ArmedAiAttempt, AuthServiceClientError> {
        let res = self
            .client
            .post(format!("{}/internal/amalgament/credits/arm", self.url))
            .json(&ArmAttemptRequest {
                user_id,
                organization_id,
                message_id,
                attempt_id,
                reservation_id,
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

    /// Release a closed run's hold only after the financial journal proves the
    /// attempt was never admitted. The platform independently checks exact IDs.
    #[tracing::instrument(skip_all, err)]
    pub async fn amalgament_release_ai_attempt(
        &self,
        organization_id: Uuid,
        message_id: Uuid,
        attempt_id: Uuid,
        reservation_id: Uuid,
    ) -> Result<ReleasedAiAttempt, AuthServiceClientError> {
        let res = self
            .client
            .post(format!("{}/internal/amalgament/credits/release", self.url))
            .json(&ReleaseAttemptRequest {
                organization_id,
                message_id,
                attempt_id,
                reservation_id,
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
            reqwest::StatusCode::BAD_REQUEST
            | reqwest::StatusCode::CONFLICT
            | reqwest::StatusCode::UNPROCESSABLE_ENTITY => Err(AuthServiceClientError::Conflict),
            _ => Err(error_for_status(res).await),
        }
    }

    /// Reserve credits before one bounded provider attempt. Any non-200
    /// answer is a refusal to execute; callers must not retry a denial in a
    /// tight loop or release a hold after an uncertain provider outcome.
    /// [`AiAttemptReceipt::Unbilled`] holds nothing: see its docs. `model`
    /// is sent only for research, which the authentication service holds at
    /// cost; AI passes `None`. With `allow_shortfall`, a platform that
    /// supports it holds the full quote while it fits available credit plus
    /// the organization's negative cap (and available is over its floor);
    /// an older one ignores it and holds the quote against available credit.
    #[tracing::instrument(skip(self, user_id), err)]
    pub async fn amalgament_reserve_ai_attempt(
        &self,
        user_id: &str,
        message_id: Uuid,
        attempt_id: Uuid,
        max_provider_cost_micros: u64,
        max_tokens: u64,
        model: Option<&str>,
        allow_shortfall: bool,
    ) -> Result<AiAttemptReceipt, AuthServiceClientError> {
        let res = self
            .client
            .post(format!("{}/internal/amalgament/credits/reserve", self.url))
            .json(&ReserveAttemptRequest {
                user_id,
                message_id,
                attempt_id,
                max_provider_cost_micros: max_provider_cost_micros.to_string(),
                max_tokens: max_tokens.to_string(),
                model,
                allow_shortfall,
            })
            .send()
            .await
            .map_err(|e| AuthServiceClientError::RequestBuildError {
                details: e.to_string(),
            })?;
        match res.status() {
            reqwest::StatusCode::OK => {
                let answer: ReserveAnswer = res.json().await.map_err(|e| {
                    AuthServiceClientError::Generic(GenericErrorResponse {
                        message: e.to_string(),
                    })
                })?;
                AiAttemptReceipt::try_from(answer).map_err(|message| {
                    AuthServiceClientError::Generic(GenericErrorResponse {
                        message: message.to_owned(),
                    })
                })
            }
            _ => Err(error_for_status(res).await),
        }
    }

    /// Tell the operator that an internal import limit tripped. `user_id`
    /// and `app` name who and where, both absent for the all-organizations
    /// tripwire. An error means send it again later; a refusal of the
    /// request itself is [`ImportLimitAlertOutcome::Rejected`], never worth
    /// sending again.
    #[tracing::instrument(skip(self, user_id), err)]
    pub async fn amalgament_import_limit_tripped(
        &self,
        user_id: Option<&str>,
        limit: &str,
        app: Option<&str>,
        calls: Option<u64>,
    ) -> Result<ImportLimitAlertOutcome, AuthServiceClientError> {
        let res = self
            .client
            .post(format!(
                "{}/internal/amalgament/imports/limit-tripped",
                self.url
            ))
            .json(&ImportLimitRequest {
                user_id,
                limit,
                app,
                calls,
            })
            .send()
            .await
            .map_err(|e| AuthServiceClientError::RequestBuildError {
                details: e.to_string(),
            })?;
        match res.status() {
            reqwest::StatusCode::OK => res
                .json::<ImportLimitAnswer>()
                .await
                .map(|answer| {
                    if answer.alerted {
                        ImportLimitAlertOutcome::Emailed
                    } else {
                        ImportLimitAlertOutcome::NotEmailed
                    }
                })
                .map_err(|e| {
                    AuthServiceClientError::Generic(GenericErrorResponse {
                        message: e.to_string(),
                    })
                }),
            reqwest::StatusCode::BAD_REQUEST
            | reqwest::StatusCode::NOT_FOUND
            | reqwest::StatusCode::UNPROCESSABLE_ENTITY => Ok(ImportLimitAlertOutcome::Rejected),
            _ => Err(error_for_status(res).await),
        }
    }

    /// Ask whether `user_id`'s linked platform organization has bought
    /// credits, which lifts its free import allowance and makes its Composio
    /// inboxes sync hourly instead of daily. Any error means the answer is
    /// unknown.
    ///
    /// `user_id` is the `macro|email` identity, so it stays out of the span.
    #[tracing::instrument(skip(self, user_id), err)]
    pub async fn amalgament_import_check(
        &self,
        user_id: &str,
    ) -> Result<PlatformImportCheck, AuthServiceClientError> {
        let res = self
            .client
            .post(format!("{}/internal/amalgament/imports/check", self.url))
            .json(&CreditCheckRequest { user_id })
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

    /// Ask whether `user_id` is listed unlimited staff, who run as themselves
    /// in any workspace and never use its credits or purchase standing. Any
    /// error means the answer is unknown; callers treat it as not staff.
    ///
    /// `user_id` is the `macro|email` identity, so it stays out of the span.
    #[tracing::instrument(skip(self, user_id), err)]
    pub async fn amalgament_staff_check(
        &self,
        user_id: &str,
    ) -> Result<bool, AuthServiceClientError> {
        #[derive(serde::Deserialize)]
        struct StaffAnswer {
            staff: bool,
        }
        let res = self
            .client
            .post(format!("{}/internal/amalgament/staff/check", self.url))
            .json(&CreditCheckRequest { user_id })
            .send()
            .await
            .map_err(|e| AuthServiceClientError::RequestBuildError {
                details: e.to_string(),
            })?;
        match res.status() {
            reqwest::StatusCode::OK => res
                .json::<StaffAnswer>()
                .await
                .map(|answer| answer.staff)
                .map_err(|e| {
                    AuthServiceClientError::Generic(GenericErrorResponse {
                        message: e.to_string(),
                    })
                }),
            _ => Err(error_for_status(res).await),
        }
    }

    /// Ask whether `user_id` is listed unlimited staff and, if so, for their
    /// platform user and daily cost cap. `None` when they are not listed
    /// staff. Any error, or a staff answer without the budget (an older
    /// authentication service), means the answer is unknown; callers refuse.
    ///
    /// `user_id` is the `macro|email` identity, so it stays out of the span.
    #[tracing::instrument(skip(self, user_id), err)]
    pub async fn amalgament_staff_budget(
        &self,
        user_id: &str,
    ) -> Result<Option<StaffBudget>, AuthServiceClientError> {
        let res = self
            .client
            .post(format!("{}/internal/amalgament/staff/check", self.url))
            .json(&CreditCheckRequest { user_id })
            .send()
            .await
            .map_err(|e| AuthServiceClientError::RequestBuildError {
                details: e.to_string(),
            })?;
        let invalid = |message: &str| {
            AuthServiceClientError::Generic(GenericErrorResponse {
                message: message.to_owned(),
            })
        };
        match res.status() {
            reqwest::StatusCode::OK => {
                let answer: StaffCheckAnswer =
                    res.json().await.map_err(|e| invalid(&e.to_string()))?;
                if !answer.staff {
                    return Ok(None);
                }
                let platform_user_id = answer
                    .platform_user_id
                    .filter(|id| !id.is_nil())
                    .ok_or_else(|| invalid("staff answer without a platform user"))?;
                let daily_cap_micros = answer
                    .daily_cap_micros
                    .and_then(|cap| cap.parse::<u64>().ok())
                    .ok_or_else(|| invalid("staff answer without a daily cap"))?;
                Ok(Some(StaffBudget {
                    platform_user_id,
                    daily_cap_micros,
                }))
            }
            _ => Err(error_for_status(res).await),
        }
    }

    /// Ask whether `user_id`'s platform membership is a support role (the
    /// platform answers it unbilled). Routines never run as one. False for a
    /// person outside the bridge; any error means the answer is unknown.
    ///
    /// `user_id` is the `macro|email` identity, so it stays out of the span.
    #[tracing::instrument(skip(self, user_id), err)]
    pub async fn amalgament_support_check(
        &self,
        user_id: &str,
    ) -> Result<bool, AuthServiceClientError> {
        #[derive(serde::Deserialize)]
        struct Answer {
            support: bool,
        }
        let res = self
            .client
            .post(format!(
                "{}/internal/amalgament/role/support-check",
                self.url
            ))
            .json(&CreditCheckRequest { user_id })
            .send()
            .await
            .map_err(|e| AuthServiceClientError::RequestBuildError {
                details: e.to_string(),
            })?;
        match res.status() {
            reqwest::StatusCode::OK => res
                .json::<Answer>()
                .await
                .map(|answer| answer.support)
                .map_err(|e| {
                    AuthServiceClientError::Generic(GenericErrorResponse {
                        message: e.to_string(),
                    })
                }),
            _ => Err(error_for_status(res).await),
        }
    }

    /// Ask whether `user_id`'s linked platform organization may spend credits
    /// on new AI work. Any error, including the service's 503 when the
    /// platform cannot be reached, means the answer is unknown.
    ///
    /// `user_id` is the `macro|email` identity, so it stays out of the span.
    #[tracing::instrument(skip(self, user_id), err)]
    pub async fn amalgament_credit_check(
        &self,
        user_id: &str,
    ) -> Result<PlatformCreditCheck, AuthServiceClientError> {
        let res = self
            .client
            .post(format!("{}/internal/amalgament/credits/check", self.url))
            .json(&CreditCheckRequest { user_id })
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

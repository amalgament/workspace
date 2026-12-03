use super::*;
use crate::domain::{
    AdmissionFuture, AiAdmissionError, AiAdmissionService, DenyReason,
    platform_credits::PlatformCreditsAdmission,
};
use ai_usage::{AiFeature, AiUsageEnforcement};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
};

/// A linked user is decided by the platform alone, so the workspace
/// admission underneath must never be asked.
struct NeverAsked;

impl AiAdmissionService for NeverAsked {
    fn admit<'a>(
        &'a self,
        _user: &'a MacroUserIdStr<'_>,
        _feature: AiFeature,
    ) -> AdmissionFuture<'a> {
        panic!("a linked user must not fall back to the workspace allowance")
    }
}

/// Every denial the authentication service can send. `expected` matches
/// exhaustively, so a new denial cannot compile without a decision there.
const ALL_DENIALS: [PlatformCreditDenial; 7] = [
    PlatformCreditDenial::NoCredit,
    PlatformCreditDenial::LimitReached,
    PlatformCreditDenial::NotMember,
    PlatformCreditDenial::PrepaidRequired,
    PlatformCreditDenial::NotChargedYet,
    PlatformCreditDenial::StaffLimitReached,
    PlatformCreditDenial::SupportNoBudget,
];

/// What an Amalgament host (every-feature mode) answers a person's chat with.
fn expected(denial: PlatformCreditDenial) -> Result<(), AiAdmissionError> {
    match denial {
        PlatformCreditDenial::NoCredit => {
            Err(AiAdmissionError::Denied(DenyReason::AllowanceExhausted))
        }
        PlatformCreditDenial::LimitReached | PlatformCreditDenial::StaffLimitReached => {
            Err(AiAdmissionError::Denied(DenyReason::OverageLimitReached))
        }
        PlatformCreditDenial::NotMember => Err(AiAdmissionError::Denied(DenyReason::SessionEnded)),
        // The per-attempt hold decides on a prepaid platform.
        PlatformCreditDenial::PrepaidRequired => Ok(()),
        PlatformCreditDenial::NotChargedYet => Err(AiAdmissionError::Unavailable),
        PlatformCreditDenial::SupportNoBudget => {
            Err(AiAdmissionError::Denied(DenyReason::SupportNoBudget))
        }
    }
}

async fn admit_with_answer(answer: serde_json::Value) -> Result<(), AiAdmissionError> {
    let auth = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/check"))
        .respond_with(ResponseTemplate::new(200).set_body_json(answer))
        .expect(1)
        .mount(&auth)
        .await;
    let admission = PlatformCreditsAdmission::new(
        Arc::new(NeverAsked),
        HttpPlatformCredits::new(Arc::new(AuthServiceClient::new(
            "internal-key".to_owned(),
            auth.uri(),
        ))),
        AiUsageEnforcement::EveryFeature,
    );
    let user = MacroUserIdStr::try_from("macro|linked@example.com".to_owned()).unwrap();
    admission.admit(&user, AiFeature::Chat).await
}

#[tokio::test]
async fn each_platform_denial_reaches_its_own_refusal() {
    for denial in ALL_DENIALS {
        let answer = serde_json::json!({ "linked": true, "allowed": false, "reason": denial });
        assert_eq!(
            admit_with_answer(answer).await,
            expected(denial),
            "{denial:?}"
        );
    }
}

#[tokio::test]
async fn only_a_lack_of_credit_or_a_spending_limit_asks_for_payment() {
    for denial in ALL_DENIALS {
        let answer = serde_json::json!({ "linked": true, "allowed": false, "reason": denial });
        let wants_payment = admit_with_answer(answer)
            .await
            .err()
            .is_some_and(AiAdmissionError::wants_payment);
        let money = matches!(
            denial,
            PlatformCreditDenial::NoCredit
                | PlatformCreditDenial::LimitReached
                | PlatformCreditDenial::StaffLimitReached
        );
        assert_eq!(wants_payment, money, "{denial:?}");
    }
}

#[tokio::test]
async fn an_ended_support_session_is_not_out_of_credits() {
    // The platform answers 404 (no current membership epoch) once a support
    // seat's staff sign-in has passed its window; the authentication service
    // reports that as `not_member`.
    let answer = serde_json::json!({ "linked": true, "allowed": false, "reason": "not_member" });
    assert_eq!(
        admit_with_answer(answer).await,
        Err(AiAdmissionError::Denied(DenyReason::SessionEnded))
    );
}

#[tokio::test]
async fn an_unlinked_person_in_every_feature_mode_is_told_so() {
    assert_eq!(
        admit_with_answer(serde_json::json!({ "linked": false })).await,
        Err(AiAdmissionError::Denied(DenyReason::PlatformNotLinked))
    );
}
